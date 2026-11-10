//! 右側の、選んだ要素の詳細（Epic）と、やり取りのタイムライン。

use super::*;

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
            Sel::Bundle(id) => self
                .board
                .get_bundle(id)
                .ok()
                .map(|b| self.bundle_detail(&b, cx)),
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
        let dir = t.effective_dir().to_string();
        let mut d = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().text_color(theme::dim()).child(format!("Epic #{id}")))
                    .child(chip(t.state.label(), state_color(t.state)))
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
                    ),
            )
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(t.title.clone()),
            )
            .child(meta_row("優先度", t.priority.label().to_string()))
            .when_some(t.origin.clone(), |d, o| {
                d.child(meta_row(
                    "出どころ",
                    format!(
                        "{}{} からの依頼（link #{}）",
                        self.account_label(&o.account),
                        o.epic_id.map(|n| format!(" の #{n}")).unwrap_or_default(),
                        o.link_id
                    ),
                ))
            })
            .child(meta_row(
                "Project",
                self.epic_project(t)
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| "なし".into()),
            ))
            .child(meta_row(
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
                        .child(div().flex_1().min_w_0().child(meta_row(
                            "worktree",
                            if exists {
                                short_path(&w)
                            } else {
                                format!("{}（片付け済み）", short_path(&w))
                            },
                        )))
                        .when(exists && finished, |d| {
                            d.child(button(
                                "worktree-cleanup",
                                "worktree を片付ける",
                                theme::dim(),
                                cx.listener(move |this, _, _, cx| this.cleanup_worktree(id, cx)),
                            ))
                        }),
                )
            })
            .when_some(t.branch.clone(), |d, b| d.child(meta_row("ブランチ", b)))
            .when(!t.depends_on.is_empty(), |d| {
                d.child(meta_row(
                    "依存",
                    t.depends_on
                        .iter()
                        .map(|x| format!("#{x}"))
                        .collect::<Vec<_>>()
                        .join(" "),
                ))
            })
            .child(meta_row(
                "担当",
                match &agent {
                    Some(a) if a.live => format!(
                        "{agent_name}（{}）",
                        agent_activity(Some(a), t).unwrap_or_else(|| "起動中".into())
                    ),
                    Some(_) => format!("{agent_name}（終了）"),
                    None => "まだ起動していません".into(),
                },
            ))
            .child(meta_row(
                "作成",
                format!("{}（{}）", ago(t.created_at), t.created_by),
            ))
            .when_some(agent.as_ref().and_then(|a| a.info.clone()), |d, i| {
                d.child(meta_row("状態", i.summary()))
                    .when_some(i.branch.clone().filter(|_| t.branch.is_none()), |d, b| {
                        d.child(meta_row("ブランチ", b))
                    })
            })
            .when_some(self.usage.get(&id).cloned(), |d, u| {
                d.child(meta_row("利用量", usage_text(&u)))
            });

        if let Some(s) = blocked {
            let msg = s
                .msg
                .clone()
                .unwrap_or_else(|| s.kind.clone().unwrap_or_else(|| "確認".into()));
            let an = agent_name.clone();
            let an2 = agent_name.clone();
            let (what, what2) = (msg.clone(), msg.clone());
            d = d.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme::warn())
                    .bg(theme::warn_bg())
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::warn())
                            .child("権限の確認で止まっています"),
                    )
                    .child(div().child(msg))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(button(
                                "allow",
                                "許可する",
                                theme::ok(),
                                cx.listener(move |this, _, _, _| {
                                    this.judge(&an, Some(id), true, &what)
                                }),
                            ))
                            .child(button(
                                "deny",
                                "拒否する",
                                theme::danger(),
                                cx.listener(move |this, _, _, _| {
                                    this.judge(&an2, Some(id), false, &what2)
                                }),
                            ))
                            .child(button(
                                "peek",
                                "画面を見る（直接話す）",
                                theme::dim(),
                                cx.listener(move |this, _, window, cx| {
                                    this.talk_to_agent(id, None, window, cx)
                                }),
                            )),
                    ),
            );
        }

        // 人間の番のもの（レビュー依頼）は、目的より上に出す
        if let Some(r) = self.reviews_section(t, cx) {
            d = d.child(r);
        }
        d = d
            .child(section_title("目的"))
            .child(div().text_color(theme::text()).child(t.goal.clone()))
            .child(self.criteria_section(t));
        if let Some(s) = &t.summary {
            d = d.child(section_title("結果")).child(div().child(s.clone()));
            if let Some(p) = &t.result_path {
                d = d.child(meta_row("詳細", short_path(p)));
            }
        }
        d = d.child(self.tasks_section(t, cx));
        if !self.sel_artifacts.is_empty() {
            d = d.child(section_title(&format!(
                "成果物（{}）",
                self.sel_artifacts.len()
            )));
            for a in &self.sel_artifacts {
                d = d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_xs()
                        .child(chip(a.kind.label(), theme::dim()))
                        .child(div().min_w_0().truncate().child(a.location.clone()))
                        .when_some(a.task_seq, |d, n| {
                            d.child(div().text_color(theme::muted()).child(format!("#{id}.{n}")))
                        })
                        .when(!a.note.is_empty(), |d| {
                            d.child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(theme::dim())
                                    .child(a.note.clone()),
                            )
                        }),
                );
            }
        }
        if !t.handoff.is_empty() {
            d = d
                .child(section_title(
                    "再開のための情報（Epic Agent が書き残したもの）",
                ))
                .child(handoff_view(&t.handoff));
        }
        if self.sel_runs.len() > 1 {
            d = d.child(section_title("起動ごとの利用量"));
            for (i, r) in self.sel_runs.iter().enumerate() {
                d = d.child(div().text_xs().text_color(theme::dim()).child(format!(
                            "{}. {}{} — ${:.2}・{}{}",
                            i + 1,
                            ago(r.started_at),
                            if r.ended_at.is_none() { "（動作中）" } else { "" },
                            r.cost_usd,
                            crate::statusline::duration(r.duration_ms.max(0) as u64),
                            r.context_max_pct
                                .map(|p| format!("・コンテキスト最大 {p:.0}%"))
                                .unwrap_or_default()
                        )));
            }
        }
        let links = self.links_for_epic(id);
        if !links.is_empty() {
            d = d.child(section_title("アカウント連携"));
            for l in links {
                d = d.child(self.link_row(l));
            }
        }
        let human_only = self.human_only;
        d = d
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(section_title("やり取り"))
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
            .child(self.timeline());
        if t.state == EpicState::Done {
            d = d
                .child(section_title("開き直す（理由を書いて Shift+Enter）"))
                .child(div().flex().child(self.reopen_input.clone()));
        }
        if matches!(t.state, EpicState::Failed | EpicState::Cancelled) {
            d = d
                .child(section_title(
                    "やり直す（理由・追加の指示は任意。書いて Shift+Enter か、上の「やり直す」）",
                ))
                .child(div().flex().child(self.retry_input.clone()));
        }
        if !t.state.is_finished() {
            d = d
                .child(section_title("担当の Epic Agent に指示"))
                .child(div().flex().child(self.instr_input.clone()));
        }

        // Epic Agent に直接話す（左のパネルがその Epic Agent の画面になる）
        if live || agent.as_ref().is_some_and(|a| a.screen.is_some()) {
            d = d.child(div().flex().child(button(
                "talk-agent",
                "Epic Agent に直接言う（画面を左に出す）",
                theme::accent(),
                cx.listener(move |this, _, window, cx| this.talk_to_agent(id, None, window, cx)),
            )));
        }
        d.into_any_element()
    }

    /// Epic の中の Task の一覧。右クリックで、その Task について質問・Epic Agent に直接言う。
    fn tasks_section(&self, e: &Epic, cx: &mut Context<Self>) -> AnyElement {
        let tasks = self.subtasks.get(&e.id).cloned().unwrap_or_default();
        let closed = tasks.iter().filter(|t| t.state.is_closed()).count();
        let mut d = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(section_title(&format!("Task（{closed}/{}）", tasks.len())));
        if tasks.is_empty() {
            d = d.child(
                div()
                    .text_xs()
                    .text_color(theme::dim())
                    .child("まだありません（Epic Agent が作業を分けると並びます）"),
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
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().text_xs().text_color(theme::dim()).child(t.label()))
                            .child(chip(t.state.label(), color))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .when(t.state == TaskState::Dropped, |d| {
                                        d.text_color(theme::dim())
                                    })
                                    .child(t.title.clone()),
                            )
                            .when(!t.assignee.is_empty(), |d| {
                                d.child(
                                    div()
                                        .text_xs()
                                        .text_color(theme::muted())
                                        .child(t.assignee.clone()),
                                )
                            }),
                    )
                    .when(!t.goal.is_empty(), |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(theme::dim())
                                .child(format!("完了条件: {}", t.goal)),
                        )
                    })
                    .when(!t.wait_reason.is_empty(), |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(theme::warn())
                                .child(format!("待っているもの: {}", t.wait_reason)),
                        )
                    })
                    .when(!t.handoff.is_empty(), |d| d.child(handoff_view(&t.handoff))),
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
                div().text_color(theme::dim()).child(none.to_string())
            } else {
                div().text_color(theme::text()).child(s.to_string())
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
                            .child(format!("Task {}", t.label())),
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
                            "Epic Agent に言う",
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
                    .child(t.title.clone()),
            )
            .child(meta_row("Epic", format!("#{eid} {}", e.title)))
            .when(!t.assignee.is_empty(), |d| {
                d.child(meta_row("担当", t.assignee.clone()))
            })
            .child(meta_row(
                "作成",
                format!("{}（{}）", ago(t.created_at), t.created_by),
            ))
            .child(meta_row("更新", ago(t.updated_at)))
            .when(!t.wait_reason.is_empty(), |d| {
                d.child(
                    div()
                        .p_2()
                        .rounded_md()
                        .border_1()
                        .border_color(theme::warn())
                        .text_color(theme::warn())
                        .child(format!("待っているもの: {}", t.wait_reason)),
                )
            })
            .child(section_title("完了条件"))
            .child(text_or(&t.goal, "設定されていません"));
        if !t.covers.is_empty() {
            d = d.child(section_title("この Task で満たす Epic の完了条件"));
            for seq in &t.covers {
                let c = criteria.iter().find(|c| c.seq == *seq);
                d = d.child(
                    div()
                        .flex()
                        .gap_2()
                        .child(div().flex_1().child(format!(
                            "{seq}. {}",
                            c.map(|c| c.text.as_str()).unwrap_or("（見つかりません）")
                        )))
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
            .child(section_title(if t.state == TaskState::Dropped {
                "取り下げた理由"
            } else {
                "結果（完了条件を確かめた結果）"
            }))
            .child(text_or(&t.result, "まだありません"));
        if !t.detail.trim().is_empty() {
            d = d
                .child(section_title("内容"))
                .child(div().child(t.detail.clone()));
        }
        if !t.handoff.is_empty() {
            d = d
                .child(section_title("再開のための情報"))
                .child(handoff_view(&t.handoff));
        }
        let arts: Vec<&Artifact> = self
            .sel_artifacts
            .iter()
            .filter(|a| a.task_seq == Some(n))
            .collect();
        if !arts.is_empty() {
            d = d.child(section_title(&format!("成果物（{}）", arts.len())));
            for a in arts {
                d = d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_xs()
                        .child(chip(a.kind.label(), theme::dim()))
                        .child(div().min_w_0().truncate().child(a.location.clone()))
                        .when(!a.note.is_empty(), |d| {
                            d.child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(theme::dim())
                                    .child(a.note.clone()),
                            )
                        }),
                );
            }
        }
        let reviews: Vec<&Review> = self
            .sel_reviews
            .iter()
            .filter(|r| r.task_seq == n)
            .collect();
        if !reviews.is_empty() {
            d = d.child(section_title("レビュー依頼"));
            for r in reviews {
                d = d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_xs()
                        .child(chip(r.state.label(), theme::warn()))
                        .child(div().min_w_0().truncate().child(r.target()))
                        .child(div().text_color(theme::muted()).child(ago(r.created_at))),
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
        d = d.child(section_title("この Task についてのやり取り"));
        if msgs.is_empty() {
            d = d.child(
                div()
                    .text_xs()
                    .text_color(theme::dim())
                    .child("まだありません"),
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
                            .child(div().text_color(theme::dim()).child(m.author.clone()))
                            .child(div().flex_1())
                            .child(div().text_color(theme::muted()).child(ago(m.created_at))),
                    )
                    .child(div().child(m.body.clone())),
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
            .child(section_title(&format!(
                "完了条件（{settled}/{}）",
                list.len()
            )));
        if list.is_empty() {
            d = d.child(div().text_xs().text_color(theme::dim()).child("ありません"));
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
                            .gap_2()
                            .child(div().text_color(color).child(mark))
                            .child(div().flex_1().child(format!("{}. {}", c.seq, c.text)))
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
                                .child(c.note.clone()),
                        )
                    }),
            );
        }
        d.into_any_element()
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
                    .child("まだありません"),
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
                            .child(div().text_color(theme::dim()).child(who))
                            .child(
                                div()
                                    .text_color(theme::muted())
                                    .child(format!("msg #{}", m.id)),
                            )
                            .child(div().flex_1())
                            .child(div().text_color(theme::muted()).child(ago(m.created_at))),
                    )
                    .child(div().child(m.body.clone())),
            );
        }
        d.into_any_element()
    }
}

/// 再開の情報（書かれている欄だけ）。
fn handoff_view(h: &Handoff) -> AnyElement {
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
                        .child(k),
                )
                .child(
                    div()
                        .flex_1()
                        .text_color(theme::dim())
                        .child(v.trim().to_string()),
                ),
        );
    }
    d.into_any_element()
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

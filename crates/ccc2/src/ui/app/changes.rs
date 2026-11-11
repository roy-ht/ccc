//! 変更スタック（Change と Bundle）の一覧と、それぞれの詳細。

use super::*;

impl BoardApp {
    pub(super) fn stack_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut root = div()
            .id("stack")
            .flex()
            .flex_col()
            .size_full()
            .p_3()
            .gap_4()
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::dim())
                            .child("取り込み済みの判定は 1 分ごとに行います"),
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
            );
        if self.stacks.is_empty() {
            root = root.child(
                div()
                    .p_4()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme::border())
                    .text_color(theme::dim())
                    .child("変更スタックは空です。worktree を使った Epic が完了すると、その成果が Change としてここに積まれます。Main session が PR・マージの単位（Bundle）を提案したら、ここで承認します（PR 用ブランチを作るか、分岐元のブランチへマージするかを選べます）。"),
            );
        }
        for rs in &self.stacks {
            // Bundle を先に、含まれる Change をその下に入れ子にして並べる
            let mut bundles = div().flex().flex_col().gap_2();
            for b in &rs.bundles {
                bundles = bundles.child(self.bundle_card(b, &rs.changes, cx));
            }
            let mut changes = div().flex().flex_col().gap_1();
            for c in &rs.changes {
                // Change 側には、所属する Bundle を出す
                let owners: Vec<&Bundle> = rs
                    .bundles
                    .iter()
                    .filter(|b| b.change_ids.contains(&c.id))
                    .collect();
                changes = changes.child(self.change_row(c, &owners, false, cx));
            }
            root = root.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .rounded_lg()
                    .bg(theme::panel())
                    .border_1()
                    .border_color(theme::border())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(short_path(&rs.repo)),
                            )
                            .child(chip(&format!("基準 {}", rs.base), theme::dim()))
                            .child(div().text_xs().text_color(theme::muted()).child(format!(
                                "統合ツリー {}",
                                stack::integration_ref(&self.board)
                            ))),
                    )
                    .child(section_title(
                        "Bundle（PR・マージの単位）と、含まれる Change",
                    ))
                    .child(if rs.bundles.is_empty() {
                        div()
                            .text_xs()
                            .text_color(theme::dim())
                            .child("まだ提案はありません")
                            .into_any_element()
                    } else {
                        bundles.into_any_element()
                    })
                    .child(section_title("Change（Epic の成果）"))
                    .child(changes),
            );
        }
        root
    }

    /// Bundle の行と、その下に入れ子にした Change の行。
    fn bundle_card(&self, b: &Bundle, changes: &[Change], cx: &mut Context<Self>) -> AnyElement {
        let id = b.id;
        let selected = self.sel == Sel::Bundle(id);
        let mut nested = div().flex().flex_col().gap_1().pl_4();
        for cid in &b.change_ids {
            nested = match changes.iter().find(|c| c.id == *cid) {
                Some(c) => nested.child(self.change_row(c, &[], true, cx)),
                None => nested.child(
                    div()
                        .text_xs()
                        .text_color(theme::dim())
                        .child(format!("Change #{cid}（見つかりません）")),
                ),
            };
        }
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .id(("bundle", id as u64))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .border_1()
                    .border_color(if selected {
                        theme::accent()
                    } else {
                        theme::border()
                    })
                    .bg(theme::card())
                    .cursor_pointer()
                    .hover(|d| d.bg(theme::card_hover()))
                    .on_click(cx.listener(move |this, _, _, cx| this.select(Sel::Bundle(id), cx)))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                            this.open_menu(Sel::Bundle(id), e.position, cx)
                        }),
                    )
                    .child(
                        div()
                            .text_color(theme::dim())
                            .child(format!("Bundle #{id}")),
                    )
                    .child(chip(b.state.label(), bundle_color(b.state)))
                    .when(b.mode == BundleMode::Merge, |d| {
                        d.child(chip("マージ", theme::violet()))
                    })
                    .when_some(
                        b.failure.filter(|_| b.state == BundleState::Failed),
                        |d, f| d.child(chip(f.label(), failure_color(f))),
                    )
                    .child(div().flex_1().truncate().child(b.title.clone()))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::dim())
                            .child(format!("Change {} 件", b.change_ids.len())),
                    ),
            )
            .child(nested)
            .into_any_element()
    }

    /// Change の行。`nested` は Bundle の下に入れ子にした行（小さく出す）。
    /// `owners` は所属する Bundle（Change の一覧で出す）。
    fn change_row(
        &self,
        c: &Change,
        owners: &[&Bundle],
        nested: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = c.id;
        let selected = self.sel == Sel::Change(id);
        // 同じ Change が Bundle の下と Change の一覧の両方に出るので、要素の id を分ける
        let key = if nested { "bundle-change" } else { "change" };
        let mut row = div()
            .id((key, id as u64))
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py(if nested { px(4.) } else { px(8.) })
            .rounded_md()
            .border_1()
            .border_color(if selected {
                theme::accent()
            } else {
                theme::border()
            })
            .bg(theme::card())
            .cursor_pointer()
            .hover(|d| d.bg(theme::card_hover()))
            .when(nested, |d| d.text_sm())
            .on_click(cx.listener(move |this, _, _, cx| this.select(Sel::Change(id), cx)))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    this.open_menu(Sel::Change(id), e.position, cx)
                }),
            )
            .child(
                div()
                    .text_color(theme::dim())
                    .child(format!("Change #{id}")),
            )
            .child(chip(c.state.label(), change_color(c.state)))
            .child(div().flex_1().truncate().child(c.title.clone()))
            .when_some(c.epic_id, |d, t| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme::dim())
                        .child(format!("Epic #{t}")),
                )
            })
            .when(c.conflict.is_some(), |d| {
                d.child(chip("衝突", theme::danger()))
            });
        if !nested {
            row = if owners.is_empty() {
                row.child(chip("Bundle なし", theme::dim()))
            } else {
                owners.iter().fold(row, |r, b| {
                    r.child(chip(
                        &format!("Bundle #{} {}", b.id, b.state.label()),
                        bundle_color(b.state),
                    ))
                })
            };
        }
        row.into_any_element()
    }

    // ---- 右側 ------------------------------------------------------------

    pub(super) fn change_detail(&self, c: &Change, cx: &mut Context<Self>) -> AnyElement {
        let stat = self.diff_stats.get(&c.id).cloned().unwrap_or_default();
        let repo = c.repo.clone();
        let epic = c.epic_id;
        let id = c.id;
        // 取り下げられるのは積み上げ中の Change だけ（Bundle などの条件は取り下げるときに確かめる）
        let droppable = c.state == ChangeState::Stacked;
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
                            .child(format!("Change #{}", c.id)),
                    )
                    .child(chip(
                        c.state.label(),
                        if c.state == ChangeState::Dropped {
                            theme::dim()
                        } else {
                            theme::accent()
                        },
                    ))
                    .child(div().flex_1())
                    .when(droppable, |d| {
                        d.child(button(
                            "drop-change",
                            if form.is_some() {
                                "取り下げをやめる"
                            } else {
                                "取り下げ…"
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
                    .child(c.title.clone()),
            )
            .child(meta_row("リポジトリ", short_path(&c.repo)))
            .child(meta_row("ブランチ", c.branch.clone()))
            .child(meta_row(
                "範囲",
                format!(
                    "{}..{}",
                    &c.base_rev[..c.base_rev.len().min(8)],
                    &c.head_rev[..c.head_rev.len().min(8)]
                ),
            ))
            .child(meta_row("Bundle", {
                let owners: Vec<String> = self
                    .stacks
                    .iter()
                    .flat_map(|rs| rs.bundles.iter())
                    .filter(|b| b.change_ids.contains(&id))
                    .map(|b| format!("#{}（{}）{}", b.id, b.state.label(), b.title))
                    .collect();
                if owners.is_empty() {
                    "どの Bundle にも入っていません".to_string()
                } else {
                    owners.join(" / ")
                }
            }))
            .when_some(c.conflict.clone(), |d, f| {
                d.child(
                    div()
                        .p_3()
                        .rounded_lg()
                        .border_1()
                        .border_color(theme::danger())
                        .child(format!("基準のブランチ・先に積まれた変更と衝突しています: {f}（Main session の change_resolve で解消の Epic を作れます）")),
                )
            })
            .when(c.state == ChangeState::Dropped, |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme::dim())
                        .child("取り下げた Change です。統合ツリーには入りません。ブランチは残してあります（理由はやり取りの記録にあります）"),
                )
            })
            .when_some(form, |d, reason| {
                d.child(self.drop_section(id, reason, cx))
            })
            .child(section_title("変更の量"))
            .child(screen_box(&stat, 30))
            .child(section_title("質問と回答"))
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
            .child(section_title("取り下げる"))
            .child(
                div()
                    .text_xs()
                    .text_color(theme::dim())
                    .child("取り下げた Change は統合ツリーから外れ、後ろの Change の衝突がこれによるものなら解けます。ブランチは消しません。提案中の Bundle からは外します。"),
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
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("Change #{id} を取り下げます。よろしいですか？")),
                    )
                    .child(meta_row("理由", r))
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

    pub(super) fn bundle_detail(&self, b: &Bundle, cx: &mut Context<Self>) -> AnyElement {
        let id = b.id;
        let proposed = b.state == BundleState::Proposed;
        // 失敗したもの（衝突・未コミットの変更で中止したなど）は、直してから同じ Bundle のまま再挑戦できる
        let failed = b.state == BundleState::Failed;
        let approve = |key: &'static str, label: &'static str, mode: BundleMode| {
            button(
                key,
                label,
                if b.mode == mode {
                    theme::ok()
                } else {
                    theme::dim()
                },
                cx.listener(move |this, _, _, cx| {
                    if failed {
                        this.retry_bundle(id, mode, cx)
                    } else {
                        this.approve_bundle(id, mode, cx)
                    }
                }),
            )
        };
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
                            .child(format!("Bundle #{id}")),
                    )
                    .child(chip(b.state.label(), bundle_color(b.state)))
                    .when_some(b.failure, |d, f| {
                        d.child(chip(
                            &format!(
                                "{}{}",
                                if failed { "失敗の理由: " } else { "前回の失敗: " },
                                f.label()
                            ),
                            failure_color(f),
                        ))
                    })
                    .child(div().flex_1())
                    .when(proposed, |d| {
                        d.child(approve(
                            "approve-pr",
                            "承認して PR 用ブランチを作る",
                            BundleMode::Pr,
                        ))
                        .child(approve(
                            "approve-merge",
                            "承認して分岐元へマージ",
                            BundleMode::Merge,
                        ))
                    })
                    .when(failed, |d| {
                        d.child(approve(
                            "retry-pr",
                            "再挑戦: PR 用ブランチを作る",
                            BundleMode::Pr,
                        ))
                        .child(approve(
                            "retry-merge",
                            "再挑戦: 分岐元へマージ",
                            BundleMode::Merge,
                        ))
                    })
                    .when(proposed || failed, |d| {
                        d.child(button(
                            "reject",
                            "却下",
                            theme::danger(),
                            cx.listener(move |this, _, _, cx| this.decide_bundle(id, false, cx)),
                        ))
                    }),
            )
            .when(failed, |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme::dim())
                        .child(match b.failure {
                            Some(BundleFailure::Conflict) => "衝突した Change を解消してから（Main session の change_resolve）、同じ Bundle のまま再挑戦できます。衝突したままの Change があると再挑戦できません。",
                            Some(BundleFailure::Dirty) => "分岐元のブランチを開いている作業ディレクトリの未コミットの変更をコミットするか片付けてから、同じ Bundle のまま再挑戦できます。",
                            _ => "原因を取り除いてから、同じ Bundle のまま再挑戦できます（新しい Bundle は作りません）。",
                        }),
                )
            })
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(b.title.clone()),
            )
            .child(meta_row("リポジトリ", short_path(&b.repo)))
            .child(section_title("含まれる Change"))
            .child({
                let all: Vec<&Change> = self.stacks.iter().flat_map(|rs| rs.changes.iter()).collect();
                let mut list = div().flex().flex_col().gap_1();
                for cid in &b.change_ids {
                    list = match all.iter().find(|c| c.id == *cid) {
                        Some(c) => list.child(self.change_row(c, &[], true, cx)),
                        None => list.child(
                            div()
                                .text_xs()
                                .text_color(theme::dim())
                                .child(format!("Change #{cid}（見つかりません）")),
                        ),
                    };
                }
                list
            })
            .child(meta_row(
                "提案",
                format!(
                    "{}（{}）{}",
                    ago(b.created_at),
                    b.created_by,
                    if b.auto { "・自動" } else { "" }
                ),
            ))
            .child(meta_row(
                "承認したら",
                match b.mode {
                    BundleMode::Pr => "PR 用ブランチを作る（push と PR の作成は人間の許可を得て Main session が行う）".to_string(),
                    BundleMode::Merge => format!(
                        "分岐元のブランチ（{}）へ直接マージする。衝突したら何も変えずに中止する",
                        stack::base_name(&self.board, &b.repo)
                    ),
                },
            ))
            .when_some(b.branch.clone(), |d, br| {
                d.child(meta_row(
                    if b.mode == BundleMode::Merge {
                        "マージ先"
                    } else {
                        "ブランチ"
                    },
                    br,
                ))
            })
            .when(!b.note.is_empty(), |d| {
                d.child(section_title("説明"))
                    .child(div().child(b.note.clone()))
            })
            .when_some(b.result.clone(), |d, r| {
                d.child(section_title(
                    if b.failure.is_some() && !failed {
                        "前回の結果"
                    } else {
                        "結果"
                    },
                ))
                    .child(div().text_color(theme::dim()).child(r))
            })
            .child(section_title("質問と回答"))
            .child(self.timeline())
            .into_any_element()
    }
}

fn change_color(s: ChangeState) -> Rgba {
    match s {
        ChangeState::Stacked => theme::accent(),
        ChangeState::Bundled => theme::violet(),
        ChangeState::Merged => theme::ok(),
        ChangeState::Dropped => theme::dim(),
    }
}

fn bundle_color(s: BundleState) -> Rgba {
    match s {
        BundleState::Proposed => theme::warn(),
        BundleState::Approved => theme::accent(),
        BundleState::Created | BundleState::Merged => theme::ok(),
        BundleState::Rejected | BundleState::Failed => theme::danger(),
    }
}

fn failure_color(f: BundleFailure) -> Rgba {
    match f {
        BundleFailure::Conflict => theme::danger(),
        BundleFailure::Dirty => theme::warn(),
        BundleFailure::Other => theme::dim(),
    }
}

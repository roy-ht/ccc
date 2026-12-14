//! Project の一覧（ボードの左端）・見出し・作成と編集の欄。

use super::*;

impl BoardApp {
    pub(super) fn open_project_form(&mut self, editing: Option<i64>, cx: &mut Context<Self>) {
        self.menu = None;
        let p = editing.and_then(|id| self.project(id).cloned());
        let (name, host, dir, shared, copied, cleanup, instructions) = match &p {
            Some(p) => (
                p.name.clone(),
                p.host.clone().unwrap_or_default(),
                p.dir.clone(),
                p.shared.join("\n"),
                p.copied.join("\n"),
                p.cleanup.join("\n"),
                p.instructions.clone(),
            ),
            None => Default::default(),
        };
        self.pf_name.update(cx, |i, cx| i.set_text(&name, cx));
        self.pf_host.update(cx, |i, cx| i.set_text(&host, cx));
        self.pf_dir.update(cx, |i, cx| i.set_text(&dir, cx));
        self.pf_shared.update(cx, |i, cx| i.set_text(&shared, cx));
        self.pf_copied.update(cx, |i, cx| i.set_text(&copied, cx));
        self.pf_cleanup.update(cx, |i, cx| i.set_text(&cleanup, cx));
        self.pf_instructions
            .update(cx, |i, cx| i.set_text(&instructions, cx));
        let trunk = p.as_ref().and_then(|p| p.trunk.clone()).unwrap_or_default();
        let merge_test = p.as_ref().map(|p| p.merge_test.clone()).unwrap_or_default();
        self.pf_trunk.update(cx, |i, cx| i.set_text(&trunk, cx));
        self.pf_merge_test
            .update(cx, |i, cx| i.set_text(&merge_test, cx));
        self.pf_scroll.set_offset(gpui::point(px(0.), px(0.)));
        let gh = self.load_github_form(editing, cx);
        self.project_form = Some(ProjectForm {
            editing,
            error: None,
            confirm_delete: false,
            auto_cleanup: p.as_ref().is_none_or(|p| !p.auto_cleanup_off),
            keepalive: p.as_ref().is_none_or(|p| !p.keepalive_off),
            notify_title: p.as_ref().is_none_or(|p| !p.notify_title_off),
            trunk_merge: p.as_ref().is_none_or(|p| p.trunk_merge),
            method: p
                .as_ref()
                .map_or(PrMergeMethod::Squash, |p| p.pr_merge_method),
            gh,
        });
        cx.notify();
    }

    pub(super) fn save_project(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.project_form.as_mut() else {
            return;
        };
        let host = self.pf_host.read(cx).text().trim().to_string();
        let np = NewProject {
            name: self.pf_name.read(cx).text().trim().to_string(),
            host: (!host.is_empty()).then_some(host),
            dir: self.pf_dir.read(cx).text().trim().to_string(),
            shared: lines(&self.pf_shared.read(cx).text()),
            copied: lines(&self.pf_copied.read(cx).text()),
            cleanup: lines(&self.pf_cleanup.read(cx).text()),
            instructions: self.pf_instructions.read(cx).text(),
        };
        // 作るときは project_create と同じ検査（場所のおかしさも見る）。直すときは、前からある Project を
        // 保存できなくならないよう、ディレクトリがあるかだけを見る
        let dir_err = if form.editing.is_none() {
            ccc2_board::check_local_dir(
                &np,
                Some(&crate::config::home()),
                Some(&crate::config::root()),
            )
            .err()
            .map(|e| e.to_string().trim_start_matches("invalid: ").to_string())
        } else {
            (np.host.is_none() && !np.dir.is_empty() && !std::path::Path::new(&np.dir).is_dir())
                .then(|| format!("ディレクトリがありません: {}", np.dir))
        };
        if let Some(err) = dir_err {
            form.error = Some(err);
            cx.notify();
            return;
        }
        let off = !form.auto_cleanup;
        let keepalive_off = !form.keepalive;
        let notify_title_off = !form.notify_title;
        let (trunk_merge, method) = (form.trunk_merge, form.method);
        let gh = self.gh_in.settings(&form.gh, cx);
        let trunk = self.pf_trunk.read(cx).text();
        let merge_test = self.pf_merge_test.read(cx).text();
        let res = match form.editing {
            Some(id) => self.board.update_project(id, &np),
            None => self.board.create_project(&np),
        }
        .and_then(|p| {
            self.board.set_project_auto_cleanup_off(p.id, off)?;
            self.board.set_project_keepalive_off(p.id, keepalive_off)?;
            self.board
                .set_project_notify_title_off(p.id, notify_title_off)?;
            self.board.set_project_github(p.id, &gh)?;
            // default ブランチはアカウント共通の印にも書く（印の中で変えないと、次の見回りで印に戻される）
            let set = || {
                self.board
                    .set_project_branching(
                        p.id,
                        Some(trunk.as_str()),
                        trunk_merge,
                        method,
                        &merge_test,
                    )
                    .map_err(|e| e.to_string())
            };
            if let Err(why) = ccc2_mcp::shared::with_shared(&self.board, &p, set) {
                return Err(ccc2_board::Error::Invalid(why));
            }
            self.board.get_project(p.id)
        });
        match res {
            Ok(p) => {
                let created = form.editing.is_none();
                self.project_form = None;
                self.flash(if created {
                    format!("Project「{}」を作りました", p.name)
                } else {
                    format!("Project「{}」を保存しました", p.name)
                });
                self.reload();
                self.scope = Scope::Project(p.id);
            }
            Err(e) => form.error = Some(e.to_string().trim_start_matches("invalid: ").to_string()),
        }
        cx.notify();
    }

    pub(super) fn delete_project(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.project_form.as_mut() else {
            return;
        };
        let Some(id) = form.editing else { return };
        if !form.confirm_delete {
            form.confirm_delete = true;
            cx.notify();
            return;
        }
        match self.board.delete_project(id) {
            Ok(()) => {
                self.project_form = None;
                self.flash("Project を削除しました（終わった Epic は「Project なし」に移ります）");
                self.scope = Scope::Summary;
                self.reload();
            }
            Err(e) => {
                form.error = Some(e.to_string().trim_start_matches("invalid: ").to_string());
                form.confirm_delete = false;
            }
        }
        cx.notify();
    }

    /// ディレクトリを選ぶダイアログを開き、選んだものを欄に入れる。
    pub(super) fn pick_dir(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Project のディレクトリ".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(p) = paths.first()
            {
                let p = p.display().to_string();
                let _ = this.update(cx, |v, cx| {
                    v.pf_dir.update(cx, |i, cx| i.set_text(&p, cx));
                    if v.pf_name.read(cx).text().trim().is_empty()
                        && let Some(n) = std::path::Path::new(&p).file_name()
                    {
                        let n = n.to_string_lossy().to_string();
                        v.pf_name.update(cx, |i, cx| i.set_text(&n, cx));
                    }
                });
            }
        })
        .detach();
    }

    /// ボードの上の、今の Project の見出し。
    pub(super) fn scope_header(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        // サマリー・Project・Project なしで同じ見た目（色の印・表題・補足・右端のボタン）にそろえる。
        // サマリー以外は左端に ← を置き、押すとサマリーへ戻る。
        // 幅が足りないとき（未取り込みのマークとボタンが並ぶとき）は、はみ出さずに折り返す
        let frame = |color: Rgba, title: String, sub: String, back: bool| {
            div()
                .flex()
                .flex_wrap()
                .flex_shrink_0()
                .items_center()
                .gap_x_2()
                .gap_y_1()
                .mx_3()
                .pt_3()
                .pb_2()
                .border_b_1()
                .border_color(theme::border())
                .when(back, |d| {
                    d.child(
                        div()
                            .id("scope-back")
                            .flex_shrink_0()
                            .px_2()
                            .py(px(1.))
                            .rounded_md()
                            .text_size(px(15.))
                            .text_color(theme::dim())
                            .cursor_pointer()
                            .hover(|d| d.bg(theme::card_hover()).text_color(theme::text()))
                            .child("←")
                            .on_click(
                                cx.listener(|this, _, _, cx| this.set_scope(Scope::Summary, cx)),
                            ),
                    )
                })
                .child(div().w(px(4.)).h(px(18.)).rounded_sm().bg(color))
                // 長い Project の名前は、欄の幅を超えずに折り返す（折り返す行なので、縮むのを許す）
                .child(
                    div()
                        .min_w_0()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(15.))
                        .child(title),
                )
                // 場所は残りの幅に収めて切り詰める（右のボタンを次の行へ押し出さない）
                .child(
                    div()
                        .flex_1()
                        .min_w(px(40.))
                        .text_xs()
                        .text_color(theme::dim())
                        .truncate()
                        .child(sub),
                )
        };
        let id = match self.scope {
            Scope::Summary => {
                // 右端に「未完了だけ」の切り替え（オンで完了・中止を出さない。失敗はやり直し待ちとして出す。ui.json に保存）
                let only = self.layout.summary_unfinished_only();
                let sub = if only {
                    "Project ごとの未完了の Epic（最大 5 件。失敗を含み、完了・中止は出さない）"
                } else {
                    "Project ごとの Epic（最大 5 件。終わったものも含む）"
                };
                return Some(
                    frame(theme::accent(), "サマリー".into(), sub.into(), false)
                        .child(
                            toggle(
                                "summary-unfinished-only",
                                "未完了だけ",
                                only,
                                cx.listener(|this, _, _, cx| {
                                    this.set_summary_unfinished_only(
                                        !this.layout.summary_unfinished_only(),
                                        cx,
                                    )
                                }),
                            )
                            .tooltip(text_tip(
                                "オンにすると、待機・実行中・要判断・確認待ちと失敗（やり直し待ち）の Epic だけを出します",
                            )),
                        )
                        .into_any_element(),
                );
            }
            Scope::Unassigned => {
                return Some(
                    frame(
                        theme::dim(),
                        "Project なし".into(),
                        "Project に属さない Epic".into(),
                        true,
                    )
                    .into_any_element(),
                );
            }
            Scope::Project(id) => id,
        };
        let p = self.project(id)?.clone();
        let pid = p.id;
        let mut sub = if p.is_remote() {
            p.location()
        } else {
            short_path(&p.dir)
        };
        // 誰が作ったかは押せる札にせず、場所の後ろに小さく添える
        if p.by_main() {
            sub.push_str(" ・ Main session が作成");
        }
        // 操作のボタンは 1 つのまとまりにして、途中で折り返さない（狭いときはまとまりごと次の行へ）
        let actions = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap_1()
            .when(!p.is_remote(), |d| {
                d.child(button(
                    "project-manual-epic",
                    "＋ 手動の Epic",
                    theme::accent(),
                    cx.listener(move |this, _, _, cx| this.create_manual_epic(pid, cx)),
                ))
            })
            .child(
                button(
                    "project-ask",
                    "質問",
                    theme::violet(),
                    cx.listener(move |this, _, window, cx| {
                        this.ask_about(Sel::Project(pid), window, cx)
                    }),
                )
                .tooltip(text_tip("この Project について Main session に質問します")),
            )
            .when(!p.is_remote(), |d| {
                d.child(button(
                    "project-explorer",
                    "Explorer",
                    theme::dim(),
                    cx.listener(move |this, _, _, cx| this.open_project_explorer(pid, cx)),
                ))
            })
            .child(button(
                "project-edit",
                "編集",
                theme::dim(),
                cx.listener(move |this, _, _, cx| this.open_project_form(Some(pid), cx)),
            ));
        Some(
            frame(rgb(p.color), p.name.clone(), sub, true)
                .when(p.is_remote(), |d| {
                    d.child(chip("リモート（実行は未対応）", theme::warn()))
                })
                .children(self.pending_mark(pid, "scope-pending", cx))
                .child(actions)
                .into_any_element(),
        )
    }

    /// 右のサイドバーの Project の一覧。
    pub(super) fn project_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let count = |pid: Option<i64>, st: EpicState| {
            self.epics
                .iter()
                .filter(|t| t.project_id == pid && t.state == st)
                .count()
        };
        let focus = self.focus.as_ref().map(|(p, _)| p.id);
        let item = |id: SharedString, active: bool| {
            div()
                .id(id)
                .flex()
                .flex_col()
                .gap(px(2.))
                .px_2()
                .py(px(6.))
                .rounded_md()
                .cursor_pointer()
                .when(active, |d| d.bg(theme::card_selected()))
                .hover(|d| d.bg(theme::card_hover()))
        };
        let reviews = |pid: Option<i64>| {
            self.epics
                .iter()
                .filter(|t| t.project_id == pid && !t.state.is_finished())
                .map(|t| self.open_review_count(t.id))
                .sum::<usize>()
        };
        let counts_line = |run: usize, dec: usize, wait: usize, rep: usize, rev: usize| {
            let mut parts = vec![];
            if rev > 0 {
                parts.push(chip(&format!("レビュー {rev}"), theme::warn()).into_any_element());
            }
            if dec > 0 {
                parts.push(chip(&format!("要判断 {dec}"), theme::warn()).into_any_element());
            }
            if rep > 0 {
                parts.push(chip(&format!("確認待ち {rep}"), theme::violet()).into_any_element());
            }
            if run > 0 {
                parts.push(chip(&format!("実行 {run}"), theme::accent()).into_any_element());
            }
            if wait > 0 {
                parts.push(chip(&format!("待機 {wait}"), theme::dim()).into_any_element());
            }
            div().flex().flex_wrap().gap_1().children(parts)
        };
        let active_all = self.epics.iter().filter(|t| !t.state.is_finished()).count();
        let mut col = div()
            .id("project-list")
            .flex()
            .flex_col()
            .gap_1()
            .size_full()
            .p_2()
            .overflow_y_scroll()
            .child(
                item("scope-summary".into(), self.scope == Scope::Summary)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().font_weight(FontWeight::SEMIBOLD).child("サマリー"))
                            .child(div().flex_1())
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::dim())
                                    .child(active_all.to_string()),
                            ),
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.set_scope(Scope::Summary, cx))),
            )
            .child(
                div()
                    .mt_2()
                    .px_2()
                    .text_xs()
                    .text_color(theme::dim())
                    .child("Project"),
            );
        for p in &self.projects {
            let pid = p.id;
            let active = self.scope == Scope::Project(pid);
            col = col.child(
                item(format!("scope-{pid}").into(), active)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .w(px(8.))
                                    .h(px(8.))
                                    .flex_shrink_0()
                                    .rounded_full()
                                    .bg(rgb(p.color)),
                            )
                            .child(div().flex_1().min_w_0().truncate().child(p.name.clone()))
                            .when(focus == Some(pid), |d| {
                                d.child(div().text_size(px(12.)).child("💬"))
                            })
                            .children(self.pending_mark(pid, "side-pending", cx)),
                    )
                    .when_some(p.host.clone(), |d, h| {
                        d.child(
                            div()
                                .pl(px(16.))
                                .text_xs()
                                .text_color(theme::muted())
                                .truncate()
                                .child(format!("接続先 {h}")),
                        )
                    })
                    .child(div().pl(px(14.)).child(counts_line(
                        count(Some(pid), EpicState::Running),
                        count(Some(pid), EpicState::NeedsDecision),
                        count(Some(pid), EpicState::Pending),
                        count(Some(pid), EpicState::Reported),
                        reviews(Some(pid)),
                    )))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.set_scope(Scope::Project(pid), cx)),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                            this.open_menu(Sel::Project(pid), e.position, cx)
                        }),
                    ),
            );
        }
        if self.projects.is_empty() {
            col = col.child(
                div()
                    .px_2()
                    .text_xs()
                    .text_color(theme::dim())
                    .child("まだありません"),
            );
        }
        if self.epics.iter().any(|t| t.project_id.is_none()) {
            col = col.child(
                item("scope-none".into(), self.scope == Scope::Unassigned)
                    .child(div().text_color(theme::dim()).child("Project なし"))
                    .on_click(cx.listener(|this, _, _, cx| this.set_scope(Scope::Unassigned, cx))),
            );
        }
        col.child(
            div()
                .id("project-new")
                .mt_2()
                .px_2()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .text_color(theme::accent())
                .hover(|d| d.bg(theme::card_hover()))
                .child("＋ Project")
                .on_click(cx.listener(|this, _, _, cx| this.open_project_form(None, cx))),
        )
    }

    /// Project を作る・編集する欄。
    pub(super) fn project_form_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let f = self.project_form.as_ref()?;
        let editing = f.editing;
        let field = |label: &str, input: Entity<TextInput>| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .w(px(100.))
                        .flex_shrink_0()
                        .text_color(theme::dim())
                        .child(label.to_string()),
                )
                .child(div().flex_1().flex().child(input))
        };
        // 窓が低くても保存・やめるに届くよう、見出しとボタンの並びは固定し、欄の部分だけをスクロールする
        let fields = div()
            .id("pf-fields")
            .flex()
            .flex_col()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.pf_scroll)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .gap_3()
                    .pr_2()
                    .child(help_text(
                        "ローカルならディレクトリだけ、リモートなら接続先とディレクトリを決めます。リモートでの Epic の実行はまだ対応していません（登録だけできます）。",
                    ))
                    .child(field("名前", self.pf_name.clone()))
                    .child(field("接続先", self.pf_host.clone()))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().child(field("ディレクトリ", self.pf_dir.clone())))
                            .child(button(
                                "pf-pick",
                                "選ぶ…",
                                theme::dim(),
                                cx.listener(|this, _, _, cx| this.pick_dir(cx)),
                            )),
                    )
                    .child(help_text(
                        "Epic は worktree（リポジトリの別の作業場所）で動きます。git で管理していないものは worktree に入らないので、必要なものをここに書きます（Project のディレクトリからの相対パスで書きます。../ で外も指せます）。",
                    ))
                    .child(field("共有する\nディレクトリ", self.pf_shared.clone()))
                    .child(div().pl(px(108.)).child(help_text(
                        "生成物の出力先や依存（node_modules など）を書きます。worktree には本来の場所へのリンクを置くので、相対パスで書いた出力も本来の場所に出ます。",
                    )))
                    .child(field("複製する\nファイル", self.pf_copied.clone()))
                    .child(div().pl(px(108.)).child(help_text(
                        ".env などの設定を書きます。worktree を作るときに複製します（Epic の中で書き換えても元は変わりません）。",
                    )))
                    .child(field("クリーンアップで\n削除してよい", self.pf_cleanup.clone()))
                    .child(div().pl(px(108.)).child(help_text(
                        "target/・node_modules/ など、再生成できる生成物のパターンを書きます（/ で終わるとディレクトリ、*.log のような * も使えます）。Epic が終わったとき worktree に残ったファイルがすべてこれに当たれば、知らせずに worktree を削除します。",
                    )))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().w(px(100.)).flex_shrink_0().text_color(theme::dim()).child("自動クリーンアップ"))
                            .child(button(
                                "pf-auto-cleanup",
                                if f.auto_cleanup {
                                    "☑ マージが済んだ Epic のブランチと worktree を自動で削除する"
                                } else {
                                    "☐ マージが済んだ Epic のブランチと worktree を自動で削除する"
                                },
                                theme::dim(),
                                cx.listener(|this, _, _, cx| {
                                    if let Some(f) = this.project_form.as_mut() {
                                        f.auto_cleanup = !f.auto_cleanup;
                                    }
                                    cx.notify();
                                }),
                            )),
                    )
                    .child(div().pl(px(108.)).child(help_text(
                        "Epic の Change がマージ済み（または取り下げ）になって 3 日たつと、その Epic のブランチ（ccc/<印>/epic-N）と worktree を削除し、Main session に知らせます。削除した後は開き直し・やり直しはできません（コミットされていない変更などがあれば、削除せずに知らせます）。",
                    )))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().w(px(100.)).flex_shrink_0().text_color(theme::dim()).child("キャッシュ"))
                            .child(toggle(
                                "pf-keepalive",
                                "止まっている Epic Agent のキャッシュを保つ",
                                f.keepalive,
                                cx.listener(|this, _, _, cx| {
                                    if let Some(f) = this.project_form.as_mut() {
                                        f.keepalive = !f.keepalive;
                                    }
                                    cx.notify();
                                }),
                            )),
                    )
                    .child(div().pl(px(108.)).child(help_text(
                        "Epic Agent が止まって 50 分たつと、ccc2 が [ccc] keepalive を送ってプロンプトのキャッシュが切れないようにします（上限の時間と全体の入り切りは設定の Rules）。切ると、この Project の Epic Agent には送りません。",
                    )))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().w(px(100.)).flex_shrink_0().text_color(theme::dim()).child("通知"))
                            .child(toggle(
                                "pf-notify-title",
                                "状態の通知に Epic の題名を入れる",
                                f.notify_title,
                                cx.listener(|this, _, _, cx| {
                                    if let Some(f) = this.project_form.as_mut() {
                                        f.notify_title = !f.notify_title;
                                    }
                                    cx.notify();
                                }),
                            )),
                    )
                    .child(div().pl(px(108.)).child(help_text(
                        "macOS の通知と Slack に、「#12「ログの出し方を直す」が完了」のように Epic の題名（30 字まで）を入れます。顧客の名前などが題名に入りうる Project では切ってください。切ると番号だけを送ります（レベル S のアカウントでは、この設定によらず入れません）。",
                    )))
                    .child(help_text(
                        "ブランチ: Epic は default ブランチかフィーチャーブランチのどれかを対象ブランチにし、閉じると ccc2 がそこへ自動でマージします。",
                    ))
                    .child(field("default", self.pf_trunk.clone()))
                    .child(div().pl(px(108.)).child(help_text(
                        "PR のマージ先になる基準のブランチ（手元のリポジトリのブランチの名前）",
                    )))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(div().w(px(100.)).flex_shrink_0().text_color(theme::dim()).child("default への\n直接マージ"))
                            .child(button(
                                "pf-trunk-merge-on",
                                if f.trunk_merge { "● 許可" } else { "○ 許可" },
                                if f.trunk_merge { theme::ok() } else { theme::dim() },
                                cx.listener(|this, _, _, cx| {
                                    if let Some(f) = this.project_form.as_mut() {
                                        f.trunk_merge = true;
                                    }
                                    cx.notify();
                                }),
                            ))
                            .child(button(
                                "pf-trunk-merge-off",
                                if f.trunk_merge { "○ 禁止" } else { "● 禁止" },
                                if f.trunk_merge { theme::dim() } else { theme::ok() },
                                cx.listener(|this, _, _, cx| {
                                    if let Some(f) = this.project_form.as_mut() {
                                        f.trunk_merge = false;
                                    }
                                    cx.notify();
                                }),
                            )),
                    )
                    .child(div().pl(px(108.)).child(help_text(
                        "禁止すると、Epic の対象ブランチは必ずフィーチャーブランチになり、default ブランチには PR を通してだけ入ります（ccc2 は default ブランチに直接マージしません）。",
                    )))
                    .child({
                        let mut row = div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(div().w(px(100.)).flex_shrink_0().text_color(theme::dim()).child("PR のマージの\n方式"));
                        for m in PrMergeMethod::ALL.iter().copied() {
                            let on = f.method == m;
                            row = row.child(button(
                                &format!("pf-method-{}", m.as_str()),
                                &format!("{}{}", if on { "● " } else { "○ " }, m.label()),
                                if on { theme::ok() } else { theme::dim() },
                                cx.listener(move |this, _, _, cx| {
                                    if let Some(f) = this.project_form.as_mut() {
                                        f.method = m;
                                    }
                                    cx.notify();
                                }),
                            ));
                        }
                        row
                    })
                    .child(div().pl(px(108.)).child(help_text(
                        "PR がマージされたことに気づく判定の順と、知らせの文に使います。",
                    )))
                    .child(field("マージの前の\nテスト", self.pf_merge_test.clone()))
                    .child(div().pl(px(108.)).child(help_text(
                        "対象ブランチへマージする前に、積み直した結果で動かすコマンドです（任意。CI の代わり）。落ちたらマージせず、修正の Epic を自動作成します（空白で区切り、シェルを介さずに動かすので | や && は使えません）。",
                    )))
                    .child(self.github_form_section(cx))
                    .child(field("追加の指示", self.pf_instructions.clone()))
                    .child(div().pl(px(108.)).child(help_text(
                        "この Project の Epic Agent だけに渡す指示（Markdown）です。編集すると、次に起動する（やり直す・開き直す）Epic Agent から効きます（役割の説明の後ろに追加するので、worktree にファイルは作りません。Main session も読めます）。",
                    )))
            );
        let card = div()
            .flex()
            .flex_col()
            .gap_3()
            .max_w(px(640.))
            .max_h_full()
            .min_h_0()
            .p_4()
            .rounded_lg()
            .border_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .child(
                div()
                    .flex_shrink_0()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(15.))
                    .child(if editing.is_some() {
                        "Project を編集"
                    } else {
                        "Project を作る"
                    }),
            )
            .child(fields)
            .when_some(f.error.clone(), |d, e| {
                d.child(div().flex_shrink_0().text_color(theme::danger()).child(e))
            })
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_2()
                    // 下に固定した操作の帯（欄だけがスクロールする）。境目に線を引く
                    .pt_3()
                    .border_t_1()
                    .border_color(theme::border())
                    .child(button(
                        "pf-save",
                        if editing.is_some() {
                            "保存"
                        } else {
                            "作る"
                        },
                        theme::accent(),
                        cx.listener(|this, _, _, cx| this.save_project(cx)),
                    ))
                    .child(button(
                        "pf-cancel",
                        "キャンセル",
                        theme::dim(),
                        cx.listener(|this, _, _, cx| {
                            this.project_form = None;
                            cx.notify();
                        }),
                    ))
                    .child(div().flex_1())
                    .when(editing.is_some(), |d| {
                        d.child(button(
                            "pf-delete",
                            if f.confirm_delete {
                                "もう一度押すと削除します"
                            } else {
                                "この Project を削除"
                            },
                            theme::danger(),
                            cx.listener(|this, _, _, cx| this.delete_project(cx)),
                        ))
                    }),
            );
        Some(
            div()
                .flex()
                .flex_col()
                .size_full()
                .p_4()
                .child(card)
                .into_any_element(),
        )
    }
}

/// 1 行に 1 つの入力を、空行を除いて分ける。
fn lines(s: &str) -> Vec<String> {
    s.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect()
}

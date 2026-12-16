//! 開発・画面確認用の操作（`CCC2_DEV_CMD` のファイルに書かれた命令）。

use super::*;

impl BoardApp {
    /// 打鍵の速さの測り（dev.rs の `perf-type`）: Main session の入力欄に、本物の打鍵と同じ道筋（IME の口）で 1 文字を入れる。
    /// `mark` なら変換中の文字として入れる（日本語入力の途中）。
    pub fn dev_type_main(
        &mut self,
        ch: &str,
        mark: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use gpui::EntityInputHandler;
        let fh = self.main_input.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
        let ch = ch.to_string();
        self.main_input.update(cx, |i, cx| {
            if mark {
                i.replace_and_mark_text_in_range(None, &ch, None, window, cx)
            } else {
                i.replace_text_in_range(None, &ch, window, cx)
            }
        });
    }

    /// 打鍵の速さの測り（`perf-type n newline`）: Main session の入力欄の文字を丸ごと入れ替える（行の数を変える）。
    pub fn dev_set_main(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let fh = self.main_input.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
        self.main_input.update(cx, |i, cx| i.set_text(text, cx));
    }

    /// 打鍵の速さの測り（`perf-type n stream`）: Main session の書いている途中の返答（架空）に文字を足し、
    /// 中継から差分が届いたときと同じく会話の画面を読み直す。
    pub fn dev_stream_main(&mut self, text: &str, cx: &mut Context<Self>) {
        self.streams.inject(
            launch::MAIN,
            ccc2_relay::Event::Text {
                id: u64::MAX,
                text: text.to_string(),
            },
        );
        self.chat_tick(cx);
    }

    /// 打鍵の速さの測り: 入力欄の今の文字（変換中の文字を含む）。
    pub fn dev_main_text(&self, cx: &gpui::App) -> String {
        self.main_input.read(cx).text()
    }

    /// 開発・画面確認用の操作（`CCC2_DEV_CMD` のファイルに書かれた命令）。
    pub fn dev_command(&mut self, line: &str, cx: &mut Context<Self>) {
        let mut it = line.splitn(3, ' ');
        let (a, b, c) = (
            it.next().unwrap_or(""),
            it.next().unwrap_or(""),
            it.next().unwrap_or(""),
        );
        match (a, b) {
            ("view", "board") => self.view = View::Board,
            ("view", "history") => self.view = View::History,
            ("view", "stack") => self.view = View::Stack,
            ("select", "none") => self.select(Sel::None, cx),
            ("select", "epic") => self.select(Sel::Epic(c.parse().unwrap_or(0)), cx),
            ("select", "change") => self.select(Sel::Change(c.parse().unwrap_or(0)), cx),
            // select task 7.2
            ("select", "task") => {
                if let Some((e, n)) = Board::parse_task_ref(c) {
                    self.select(Sel::Task(e, n), cx)
                }
            }
            // expand <Epic の番号>: ボードの行の Task の一覧を開く・閉じる
            ("expand", _) => self.toggle_expanded(b.parse().unwrap_or(0), cx),
            ("talk", _) => {
                let (e, n) = match Board::parse_task_ref(b) {
                    Some((e, n)) => (e, Some(n)),
                    None => (b.parse().unwrap_or(0), None),
                };
                self.side = Side::Agent(e);
                self.agent_task = n;
            }
            ("summary-unfinished", v) => {
                let on = match v {
                    "on" => true,
                    "off" => false,
                    _ => !self.layout.summary_unfinished_only(),
                };
                self.set_summary_unfinished_only(on, cx)
            }
            ("scope", "summary") => self.set_scope(Scope::Summary, cx),
            ("scope", "none") => self.set_scope(Scope::Unassigned, cx),
            ("scope", name) => {
                if let Some(id) = self.projects.iter().find(|p| p.name == name).map(|p| p.id) {
                    self.set_scope(Scope::Project(id), cx)
                }
            }
            // Project のページ（ボード）のページを開く（0 から。ページ送りのボタンと同じ）
            ("board-page", n) => self.board_page = n.parse().unwrap_or(0),
            ("project-form", _) => {
                let id = self.projects.iter().find(|p| p.name == b).map(|p| p.id);
                self.open_project_form(id, cx)
            }
            ("side", "main") => self.side = Side::Main,
            ("side", "activity") => self.side = Side::Activity,
            ("side", "log") => self.side = Side::Log,
            ("side", "links") => self.side = Side::Links,
            // 右クリックのメニューを固定の位置に出す（画面確認用）
            ("menu", _) => {
                let sel = match (b, c.parse().unwrap_or(0)) {
                    ("epic", n) => Sel::Epic(n),
                    ("project", n) => Sel::Project(n),
                    ("change", n) => Sel::Change(n),
                    _ => Sel::None,
                };
                self.menu = (sel != Sel::None).then(|| (sel, gpui::point(px(700.), px(160.))));
            }
            // 選んでいる要素を質問の対象にする（`ask` だけ）か、対象にして質問を送る
            ("ask", _) => {
                if self.sel != Sel::None {
                    self.ask = Some(self.sel);
                    self.side = Side::Main;
                }
                let text = format!("{b} {c}").trim().to_string();
                if !text.is_empty() {
                    self.submit_main(text, cx);
                }
            }
            ("instruct", _) => self.submit_instruction(format!("{b} {c}").trim().to_string(), cx),
            ("main", _) => self.submit_main(format!("{b} {c}").trim().to_string(), cx),
            ("accounts", _) => self.accounts_open = !self.accounts_open,
            // theme-menu: 見出しのテーマのメニューを開く・閉じる
            ("theme-menu", _) => self.theme_open = !self.theme_open,
            // chat-filter all|other|<Project 名>（Main の会話の欄のチップを押す）/ chat-filter more（「ほか ▾」を開く・閉じる）
            ("chat-filter", _) => {
                use super::chat_filter::ChatFilter;
                let f = match b {
                    "more" => {
                        self.chat_more_open = !self.chat_more_open;
                        cx.notify();
                        return;
                    }
                    "all" => ChatFilter::All,
                    "other" => ChatFilter::Other,
                    p => ChatFilter::Project(p.to_string()),
                };
                self.set_chat_filter(f, cx);
            }
            // main-menu: Main の欄のメニュー（☰）を開く・閉じる
            ("main-menu", _) => self.main_menu_open = !self.main_menu_open,
            // clear-recall（確認の窓を開く。tui.rs の dev_window_command）/ clear-recall key enter|escape（キーを押す）
            // / clear-recall cancel（やめる・窓の外）/ clear-recall confirm（消す）
            ("clear-recall", "key") => {
                if clear_recall::key_outcome(c) == clear_recall::KeyOutcome::Cancel {
                    self.cancel_clear_recall(cx)
                }
            }
            ("clear-recall", "cancel") => self.cancel_clear_recall(cx),
            ("clear-recall", "confirm") => self.confirm_clear_recall(cx),
            ("key", _) => self.keys(b, &[c]),
            // approve <Change の番号>（マージの確認待ちの Change の「マージする」）
            ("approve", _) => self.approve_held_change(b.parse().unwrap_or(0), cx),
            // retry 3 [理由と追加の指示]
            ("retry", _) => self.retry_epic(b.parse().unwrap_or(0), c.to_string(), cx),
            ("reopen", _) => self.reopen_epic(b.parse().unwrap_or(0), c.to_string(), cx),
            // drop-form 2（取り下げの欄を開く）/ drop 2 理由（理由を書いて確認を出す）/ drop-confirm（取り下げる）
            ("drop-form", _) => self.toggle_drop_form(b.parse().unwrap_or(0), cx),
            ("drop", _) => {
                let id = b.parse().unwrap_or(0);
                self.drop_input.update(cx, |i, cx| i.set_text(c, cx));
                self.ask_drop(id, c.to_string(), cx)
            }
            ("drop-confirm", _) => self.confirm_drop(cx),
            ("stack-project", "none") => self.open_stack_for(None, cx),
            ("stack-project", name) => {
                if let Some(id) = self.projects.iter().find(|p| p.name == name).map(|p| p.id) {
                    self.open_stack_for(Some(id), cx)
                }
            }
            ("stack-filter", "reset") => self.reset_stack_filter(cx),
            ("stack-filter", k) => match stack_filter::Kind::parse(k) {
                Some(k) => self.toggle_stack_filter(k, cx),
                None => eprintln!("ccc2: stack-filter の項目が分かりません: {k}"),
            },
            // ブランチの画面:
            // feature-form <Project 名>|none（「フィーチャーブランチを作る…」の欄を開く・閉じる）
            // / feature-name <名前>（欄に書く）/ feature-parent <ブランチの名前>|trunk / feature-default / feature-create
            ("feature-form", "none") => self.open_feature_form(None, cx),
            ("feature-form", name) => {
                if let Some(id) = self.projects.iter().find(|p| p.name == name).map(|p| p.id) {
                    self.open_feature_form(Some(id), cx)
                }
            }
            ("feature-name", _) => {
                let t = format!("{b} {c}").trim().to_string();
                self.feature_name.update(cx, |i, cx| i.set_text(&t, cx));
            }
            ("feature-parent", "trunk") => self.set_feature_parent(None, cx),
            ("feature-parent", name) => {
                let id = self.feature_named(name).map(|f| f.id);
                self.set_feature_parent(id, cx)
            }
            ("feature-create", _) => self.create_feature_from_form(cx),
            // feature pr|restack|abandon|merged|forget|reparent <ブランチの名前>（行のボタン）
            // / feature-successor <名前>|auto / feature-reparent-to <名前> / feature-force / feature-confirm / feature-cancel（確かめの欄）
            ("feature", op) => match self.feature_named(c).map(|f| f.id) {
                None => eprintln!("ccc2: ブランチが見つかりません: {c}"),
                Some(id) => match (op, changes::FeatureOp::parse(op)) {
                    (_, Some(o)) => self.feature_op(id, o, cx),
                    ("abandon", _) => self.ask_feature(Some(changes::FeatureAsk::Abandon(id)), cx),
                    ("forget", _) => self.ask_feature(Some(changes::FeatureAsk::Forget(id)), cx),
                    ("reparent", _) => self
                        .ask_feature(Some(changes::FeatureAsk::Reparent { id, parent: None }), cx),
                    ("merged", _) => self.ask_feature(
                        Some(changes::FeatureAsk::Merged {
                            id,
                            successor: None,
                            force: false,
                        }),
                        cx,
                    ),
                    _ => eprintln!("ccc2: feature の操作が分かりません: {op}"),
                },
            },
            ("feature-successor", "auto") => self.set_merge_successor(None, cx),
            ("feature-successor", name) => self.set_merge_successor(Some(name.to_string()), cx),
            ("feature-reparent-to", name) => self.set_reparent_choice(name.to_string(), cx),
            ("feature-force", _) => self.toggle_merge_force(cx),
            ("feature-confirm", _) => self.confirm_feature(cx),
            ("feature-cancel", _) => self.ask_feature(None, cx),
            // epic-hold <番号>（Epic の詳細の「閉じたら確かめてからマージする」を切り替える）
            ("epic-hold", _) => self.toggle_epic_hold(b.parse().unwrap_or(0), cx),
            // epic-workspace <番号>（Epic の詳細の「workspace を使う」を切り替える）
            ("epic-workspace", _) => self.toggle_epic_workspace(b.parse().unwrap_or(0), cx),
            ("human-only", _) => self.human_only = !self.human_only,
            // review <番号> approve|changes <コメント>
            ("review", _) => {
                let (verdict, comment) = c.split_once(' ').unwrap_or((c, ""));
                self.review_input
                    .update(cx, |i, cx| i.set_text(comment.trim(), cx));
                self.answer_review(b.parse().unwrap_or(0), verdict == "approve", cx)
            }
            ("view-file", _) => self.view_review_file(b, c, cx),
            // diff-review <番号>: Diff のレビューの窓を開く（レビュー依頼の「Diff を見る」）
            ("diff-review", _) => self.open_diff_review(b.parse().unwrap_or(0), cx),
            // pr-review <Epic の番号>: レビュー用の Epic の Diff の窓（PR のレビューの形）を開く
            ("pr-review", _) => self.open_pr_review(b.parse().unwrap_or(0), cx),
            ("review-comment", _) => {
                let t = format!("{b} {c}").trim().to_string();
                self.review_input.update(cx, |i, cx| i.set_text(&t, cx));
            }
            ("tui", _) => self.show_tui = !self.show_tui,
            // ghtkn のログインし直し（revoke → auth）を始める。SSO の URL を渡すと、SAML の 403 の見出しで
            // 分かったときと同じく窓に出す（画面確認用。ふだんは Hub が `HubCmd::Relogin` で始める）
            ("gh-relogin", src) => {
                let app = match self.account.github.source(src) {
                    Some(ccc2_github::SourceDef::Ghtkn { app, .. }) => app,
                    _ => None,
                };
                let sso = (!c.is_empty()).then(|| c.to_string());
                crate::github::ghtkn::start_relogin(app, Some(src.to_string()), sso, |_| {});
            }
            // ログインし直しの窓の見た目だけを確かめる（ghtkn を流さない）: `gh-auth demo revoking|code|done|failed [SSO の URL]`
            ("gh-auth", "demo") => {
                let (stage, sso) = c.split_once(' ').unwrap_or((c, ""));
                crate::github::ghtkn::demo_relogin(
                    stage,
                    (!sso.is_empty()).then(|| sso.to_string()),
                );
            }
            // gh-approve <ブランチの番号>: PR の欄の「承認の窓を開く…」を押したのと同じ。
            // gh-del <ブランチの番号> <下書きの番号>: 承認の窓の下書きのカードの「削除」を押したのと同じ
            ("gh-approve", _) => {
                let fid = b.parse().unwrap_or(0);
                self.gh.approve_for = Some(fid);
                self.gh.excluded.clear();
                self.gh.error = None;
            }
            ("gh-del", _) => {
                self.delete_pr_draft(b.parse().unwrap_or(0), c.trim().parse().unwrap_or(0), cx)
            }
            ("gh-auth", "hide") => crate::github::ghtkn::hide_login(),
            ("gh-auth", "show") => crate::github::ghtkn::show_login(),
            // pf <name|dir|instructions> <文>: Project の欄に書く（\n は改行）。pf-save: 保存（作る）を押す
            ("pf", _) => {
                let t = c.replace("\\n", "\n");
                let field = match b {
                    "name" => Some(&self.pf_name),
                    "dir" => Some(&self.pf_dir),
                    "instructions" => Some(&self.pf_instructions),
                    _ => None,
                };
                if let Some(f) = field.cloned() {
                    f.update(cx, |i, cx| i.set_text(&t, cx));
                }
            }
            ("pf-save", _) => self.save_project(cx),
            // stop <エージェント>: 「止める」を押す（main / epic-<番号>）。release <エージェント>: 「止めた状態を解く」
            ("stop", _) => self.stop_agent(b, cx),
            ("release", _) => self.release_agent(b, cx),
            // 入力の訂正（correct.rs）: correct（入力欄の ✎ を押す）/ fix-unread <送信待ちの番号>（Main の送信待ちの「取り消す」）/
            // fix-read <会話の発言の番号>（訂正の欄の「直して送り直す」）/ main-now <送信待ちの番号>（「今すぐ渡す」）
            ("correct", _) => self.correct_open = !self.correct_open,
            ("fix-unread", _) => {
                self.cancel_unread(b.parse().unwrap_or(0), cx);
            }
            ("fix-read", _) => {
                self.begin_fix_read(b.parse().unwrap_or(0), cx);
            }
            ("main-now", _) => self.deliver_now(b.parse().unwrap_or(0), cx),
            // cancel-outbox <送信待ちの番号>: Epic Agent・ccc2 の知らせの送信待ちの「取り消す」を押す（文を捨てる）
            ("cancel-outbox", _) => self.cancel_outbox(b.parse().unwrap_or(0), cx),
            // agent-say <文>: 左の Epic Agent の欄の入力欄から送る
            ("agent-say", _) => self.submit_agent(format!("{b} {c}").trim().to_string(), cx),
            // manual <Project 名>: その Project に手動の Epic を作る（Project の画面の「＋ 手動の Epic」）
            ("manual", name) => {
                if let Some(id) = self.projects.iter().find(|p| p.name == name).map(|p| p.id) {
                    self.create_manual_epic(id, cx)
                }
            }
            // chat-fold open|close: 会話の欄の「システム」の知らせと Main session の Task Board からの知らせ（[ccc]）をすべて開く・閉じる
            ("chat-fold", _) => self.toggle_all_system_folds(b == "open", cx),
            // chat-reload: 会話の履歴を読み直す（chat.db に外から足した発言を出す。追いかけの確かめ用）
            ("chat-reload", _) => self.chat_rev = self.chat_rev.wrapping_sub(1),
            // 会話の欄をマウスでなぞったことにして、選んだ文字を標準エラーに出す（chat-drag x1 y1 x2 y2）
            ("chat-drag", _) => {
                let v: Vec<f32> = format!("{b} {c}")
                    .split_whitespace()
                    .filter_map(|x| x.parse().ok())
                    .collect();
                if let [x1, y1, x2, y2] = v[..] {
                    let s = &self.chat_select;
                    s.mouse_down(gpui::point(px(x1), px(y1)), false);
                    s.mouse_move(gpui::point(px(x2), px(y2)));
                    s.mouse_up(gpui::point(px(x2), px(y2)));
                    eprintln!("ccc2: chat-drag: {:?}", s.selected_text());
                    cx.notify();
                }
            }
            // 会話の欄をその位置で押したことにする（chat-click x y。リンクなら開く）
            ("chat-click", _) => {
                let v: Vec<f32> = format!("{b} {c}")
                    .split_whitespace()
                    .filter_map(|x| x.parse().ok())
                    .collect();
                if let [x, y] = v[..] {
                    let p = gpui::point(px(x), px(y));
                    self.chat_select.mouse_down(p, false);
                    let url = self.chat_select.mouse_up(p);
                    eprintln!("ccc2: chat-click: {url:?}");
                    if let Some(url) = url {
                        self.follow_link(&url, cx);
                    }
                }
            }
            // text-sel detail|side|chat|main: 詳細の欄・左のパネル・会話の欄・真ん中の欄で選んでいる文字を標準エラーに出す
            // （⌘C・右クリックのコピーは、mouse-drag で選んでから tui-key cmd-c・mouse-right で試す）
            ("text-sel", _) => {
                let area = match b {
                    "side" => text_select::TextArea::Side,
                    "chat" => text_select::TextArea::Chat,
                    "main" => text_select::TextArea::Main,
                    _ => text_select::TextArea::Detail,
                };
                self.declare_hidden(area, cx);
                eprintln!(
                    "ccc2: text-sel {b}: {:?}",
                    self.selection_of(area).selected_text()
                );
            }
            // open-ref <文>: 文の中で最初に見つかった番号のリンクを押したことにする（例: open-ref レビュー #2）
            ("open-ref", _) => {
                let text = format!("{b} {c}");
                let found = crate::ui::refs::find(&text, &self.ref_known());
                match found.first() {
                    Some(&(_, r)) => self.open_ref(r, cx),
                    None => eprintln!("ccc2: open-ref: リンクになる番号がありません: {text}"),
                }
            }
            // Main session の入力欄に文字を入れる（送らない）。\n は改行にする
            ("main-input", _) => {
                let t = format!("{b} {c}").trim().replace("\\n", "\n");
                self.main_input.update(cx, |i, cx| i.set_text(&t, cx));
            }
            // 左のパネルをたたむ・開く / 幅を決める（left-width 600, right-width 500）
            ("left-toggle", _) => self.toggle_left(cx),
            // press-left main|activity|log|links / press-right projects|detail: 端のアイコンを押す（トグル）
            ("press-left", _) => {
                let side = match b {
                    "activity" => Side::Activity,
                    "log" => Side::Log,
                    "links" => Side::Links,
                    _ => Side::Main,
                };
                self.press_left(side, cx)
            }
            ("press-right", "projects") => self.layout.press_right(layout::RightTab::Projects),
            ("press-right", "detail") => self.layout.press_right(layout::RightTab::Detail),
            // 右のサイドバーをたたむ・開く / 右のアイコンを押したのと同じ（right projects|detail）
            ("right-toggle", _) => self.toggle_right(cx),
            ("right", "projects") => self.layout.open_right(layout::RightTab::Projects),
            ("right", "detail") => self.layout.open_right(layout::RightTab::Detail),
            ("left-width", _) => self
                .layout
                .set_width(layout::Edge::Left, b.parse().unwrap_or(0.)),
            ("right-width", _) => self
                .layout
                .set_width(layout::Edge::Right, b.parse().unwrap_or(0.)),
            ("detail-bottom", _) => self.detail_scroll.scroll_to_bottom(),
            // detail-scroll <px>: 詳細の欄を頭から px だけ下へ送る（長い詳細の途中の見た目の確かめ用）
            ("detail-scroll", _) => self
                .detail_scroll
                .set_offset(gpui::point(px(0.), -px(b.parse().unwrap_or(0.)))),
            // pf-bottom: Project の作成・編集の欄を下まで送る
            ("pf-bottom", _) => self.pf_scroll.scroll_to_bottom(),
            ("explorer", _) => self.open_explorer(format!("{b} {c}").trim().to_string(), cx),
            // branch-explorer <フィーチャーブランチの記録の id>: ブランチの行の「Explorer」を押したのと同じ
            ("branch-explorer", _) => self.open_branch_explorer(b.parse().unwrap_or(0), cx),
            ("settings", _) => self.open_settings(cx),
            (cmd, _) if cmd.starts_with("settings-") => {
                if let Some(h) = cx.global::<workspace::Workspace>().settings {
                    let sub = cmd.trim_start_matches("settings-").to_string();
                    let arg = format!("{b} {c}").trim().to_string();
                    let _ = h.update(cx, |v, _, cx| v.dev_command(&sub, &arg, cx));
                }
            }
            ("restart-main", _) => {
                let _ = self.tx.send(Cmd::RestartMain);
            }
            ("login", _) => {
                let _ = self.tx.send(Cmd::Login);
            }
            // keeper-type <文字>: workspace のマウントで Keeper のログインを待つ欄から keeper shell に打ち込む
            ("keeper-type", _) => {
                let _ = self.tx.send(Cmd::Send {
                    agent: crate::account_ws::keeper::TERMINAL.into(),
                    text: format!("{b} {c}").trim().to_string(),
                });
            }
            ("keeper-cancel", _) => {
                let _ = self.tx.send(Cmd::CancelWorkspaceMount);
            }
            ("login-code", _) => {
                let _ = self.tx.send(Cmd::Send {
                    agent: launch::LOGIN.into(),
                    text: format!("{b} {c}").trim().to_string(),
                });
            }
            // prompt-demo <エージェント> question|permission|terminal|done: 確認・質問で止まったことにする（done は片付けた）
            ("prompt-demo", agent) => self.prompt_demo(agent, c),
            // notice <部品の id>: Main session の確認の文を出している知らせの「全文を見る / たたむ」を押す
            // （main-blocked: 上の確認待ちの枠 / <prefix>-prompt-msg: 会話の欄の下の答える枠）
            ("notice", _) => {
                let msg = self
                    .agents
                    .get(launch::MAIN)
                    .and_then(|a| a.status.as_ref())
                    .and_then(|s| s.msg.clone());
                match (self.notice_open.remove(b), msg) {
                    (Some(_), _) | (None, None) => {}
                    (None, Some(m)) => {
                        self.notice_open.insert(b.into(), m);
                    }
                }
                cx.notify();
            }
            // answer-pick <エージェント> <質問の番号> <選択肢の番号>: 答える欄の選択肢を押す
            ("answer-pick", agent) => {
                let mut n = c.split(' ').filter_map(|x| x.parse().ok());
                if let (Some(q), Some(i)) = (n.next(), n.next()) {
                    self.dev_pick(agent, q, i, cx)
                }
            }
            // フォーム（forms.rs）: form-jump <番号> / form-comment <番号> <まとまり> <文>（自由欄を開いて書く）/
            // form-close-comment <番号> <まとまり> / form-open <番号> <鍵（reason:q1 など）> /
            // form-pick <番号> <まとまり> <質問の id> <値> / form-submit <番号> / form-allok <番号> /
            // form-scroll <番号> <px>（フォームの頭から px 下へ送る）
            ("form-jump", _) => self.jump_to_form(b.parse().unwrap_or(0), cx),
            (
                "form-comment" | "form-close-comment" | "form-open" | "form-pick" | "form-submit"
                | "form-allok" | "form-scroll",
                _,
            ) => self.dev_form(a, b.parse().unwrap_or(0), c, cx),
            _ => eprintln!("ccc2: unknown dev command: {line}"),
        }
        self.tick(cx);
    }
}

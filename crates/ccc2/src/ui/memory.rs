//! 設定ウィンドウの「Main session の記憶」（specs/ccc2/memory.md）。
//!
//! ```text
//! ┌ 決まりごと（アカウント共通）: 一覧 / 渡す先（Main・Epic Agent・両方）/ 直す・消す / 足す ┐
//! │ 決まりごと（選んでいるアカウント）: 一覧 / 直す・消す / 足す       │
//! │ 短期の記憶（Main session が書く）: 一覧 / 消す                    │
//! │ 直近の会話の文字数の上限: [7000] [保存]                          │
//! │ （直近の会話の記憶を消すのは Main の欄の ☰ から。ui/app/clear_recall.rs） │
//! └───────────────────────────────────────────────────────────┘
//! ```
//! 変えた決まりごとは、オーケストレーターが起動中の Main session（と、Epic Agent に渡すものは動いている
//! Epic Agent）に [ccc] の知らせで伝える。

use super::components::{button, section_title, toggle};
use super::text_input::{Submitted, TextInput, input_to, multiline_to};
use super::theme;
use crate::config::{
    Config, DEFAULT_KEEPALIVE_HOURS, DEFAULT_RECALL_CHARS, DEFAULT_SEND_GRACE_SECS, Paths,
};
use crate::orchestrator::Cmd;
use ccc2_board::memory::{self, CommonRules, MAX_MEMOS, MAX_RULES};
use ccc2_board::{Board, MemoryItem, RuleScope, RuleTarget};
use gpui::{AnyElement, Context, Entity, Subscription, Window, div, prelude::*, px};

/// 直近の会話の文字数として受け付ける範囲。
const RECALL_RANGE: std::ops::RangeInclusive<usize> = 0..=200_000;

pub struct MemoryEditor {
    /// 選んでいるアカウント（ID）と表示名
    account: String,
    label: String,
    common_db: Option<CommonRules>,
    board: Option<Board>,
    common: Vec<MemoryItem>,
    rules: Vec<MemoryItem>,
    memos: Vec<MemoryItem>,
    recall_chars: usize,
    /// Main session への入力を渡すまでの猶予（秒。`main_send_grace_secs`）
    grace_secs: u64,
    /// 止まっている間もキャッシュを保つ（`cache_keepalive`）と上限（時間。`cache_keepalive_hours`）
    keepalive_on: bool,
    keepalive_hours: u64,
    /// 直している決まりごと
    editing: Option<(RuleScope, i64)>,
    /// 足す共通の決まりごとの渡す先
    new_target: RuleTarget,
    /// 足すアカウントの決まりごとの渡す先（Main / すべて）
    new_rule_target: RuleTarget,
    note: Option<(bool, String)>,
    new_common: Entity<TextInput>,
    new_rule: Entity<TextInput>,
    edit_text: Entity<TextInput>,
    recall: Entity<TextInput>,
    grace: Entity<TextInput>,
    keepalive: Entity<TextInput>,
    _subs: Vec<Subscription>,
}

impl MemoryEditor {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let new_common = multiline_to(cx, "全アカウントの決まりごと（渡す先は右で選ぶ）", "追加");
        let new_rule = multiline_to(cx, "このアカウントの Main session の決まりごと", "追加");
        let edit_text = multiline_to(cx, "決まりごと", "保存");
        let recall = input_to(cx, "文字数", "保存");
        let grace = input_to(cx, "秒", "保存");
        let keepalive = input_to(cx, "時間", "保存");
        let subs = vec![
            cx.subscribe(&new_common, |this, _, ev: &Submitted, cx| {
                this.add(RuleScope::Common, Some(ev.0.clone()), cx)
            }),
            cx.subscribe(&new_rule, |this, _, ev: &Submitted, cx| {
                this.add(RuleScope::Account, Some(ev.0.clone()), cx)
            }),
            cx.subscribe(&edit_text, |this, _, ev: &Submitted, cx| {
                this.save_edit(Some(ev.0.clone()), cx)
            }),
            cx.subscribe(&recall, |this, _, ev: &Submitted, cx| {
                this.save_recall(Some(ev.0.clone()), cx)
            }),
            cx.subscribe(&grace, |this, _, ev: &Submitted, cx| {
                this.save_grace(Some(ev.0.clone()), cx)
            }),
            cx.subscribe(&keepalive, |this, _, ev: &Submitted, cx| {
                this.save_keepalive_hours(Some(ev.0.clone()), cx)
            }),
        ];
        let common_db = CommonRules::open(&memory::common_rules_path(&crate::config::root())).ok();
        MemoryEditor {
            account: String::new(),
            label: String::new(),
            common_db,
            board: None,
            common: vec![],
            rules: vec![],
            memos: vec![],
            recall_chars: DEFAULT_RECALL_CHARS,
            grace_secs: DEFAULT_SEND_GRACE_SECS,
            keepalive_on: true,
            keepalive_hours: DEFAULT_KEEPALIVE_HOURS,
            editing: None,
            new_target: RuleTarget::Main,
            new_rule_target: RuleTarget::Main,
            note: None,
            new_common,
            new_rule,
            edit_text,
            recall,
            grace,
            keepalive,
            _subs: subs,
        }
    }

    /// 選んでいるアカウントを合わせる（設定ウィンドウのタブ・定期の読み直しから呼ぶ）。
    pub fn set_account(
        &mut self,
        id: &str,
        label: &str,
        recall: usize,
        grace: u64,
        keepalive: (bool, u64),
        cx: &mut Context<Self>,
    ) {
        self.keepalive_on = keepalive.0;
        if self.account != id || self.keepalive_hours != keepalive.1 {
            self.keepalive_hours = keepalive.1;
            self.keepalive
                .update(cx, |i, cx| i.set_text(&keepalive.1.to_string(), cx));
        }
        if self.account != id || self.grace_secs != grace {
            self.grace_secs = grace;
            self.grace
                .update(cx, |i, cx| i.set_text(&grace.to_string(), cx));
        }
        if self.account != id {
            self.account = id.to_string();
            self.board = Board::open(&Paths::for_account(id).board_db()).ok();
            self.editing = None;
            self.note = None;
            self.recall_chars = recall;
            self.recall
                .update(cx, |i, cx| i.set_text(&recall.to_string(), cx));
        } else if self.recall_chars != recall {
            self.recall_chars = recall;
            self.recall
                .update(cx, |i, cx| i.set_text(&recall.to_string(), cx));
        }
        self.label = label.to_string();
        self.reload(cx);
    }

    /// 読み直す（Main session が MCP で書いた分・別のウィンドウでの変更に追いつく）。
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let common = self
            .common_db
            .as_ref()
            .and_then(|c| c.list().ok())
            .unwrap_or_default();
        let (rules, memos) = match &self.board {
            Some(b) => (
                b.list_rules().unwrap_or_default(),
                b.list_memos().unwrap_or_default(),
            ),
            None => (vec![], vec![]),
        };
        if (common.as_slice(), rules.as_slice(), memos.as_slice())
            != (
                self.common.as_slice(),
                self.rules.as_slice(),
                self.memos.as_slice(),
            )
        {
            self.common = common;
            self.rules = rules;
            self.memos = memos;
            cx.notify();
        }
    }

    fn result<T>(&mut self, r: Result<T, impl std::fmt::Display>, ok: &str) {
        self.note = Some(match r {
            Ok(_) => (true, ok.to_string()),
            Err(e) => (false, e.to_string()),
        });
    }

    fn add(&mut self, scope: RuleScope, text: Option<String>, cx: &mut Context<Self>) {
        let input = match scope {
            RuleScope::Common => self.new_common.clone(),
            RuleScope::Account => self.new_rule.clone(),
        };
        let text = text.unwrap_or_else(|| input.read(cx).text());
        let r = match (scope, &self.common_db, &self.board) {
            (RuleScope::Common, Some(c), _) => c
                .add(&text, self.new_target)
                .map(|_| ())
                .map_err(|e| e.to_string()),
            (RuleScope::Account, _, Some(b)) => b
                .add_rule_to(&text, self.new_rule_target)
                .map(|_| ())
                .map_err(|e| e.to_string()),
            _ => Err("決まりごとの保存場所を開けません".to_string()),
        };
        let ok = r.is_ok();
        self.result(
            r,
            "決まりごとを追加しました（起動中の Main session に知らせます）",
        );
        if ok {
            input.update(cx, |i, cx| i.clear(cx));
        }
        self.reload(cx);
        cx.notify();
    }

    fn start_edit(&mut self, scope: RuleScope, item: &MemoryItem, cx: &mut Context<Self>) {
        self.editing = Some((scope, item.id));
        let t = item.text.clone();
        self.edit_text.update(cx, |i, cx| i.set_text(&t, cx));
        cx.notify();
    }

    fn save_edit(&mut self, text: Option<String>, cx: &mut Context<Self>) {
        let Some((scope, id)) = self.editing else {
            return;
        };
        let text = text.unwrap_or_else(|| self.edit_text.read(cx).text());
        let r = match (scope, &self.common_db, &self.board) {
            (RuleScope::Common, Some(c), _) => {
                c.edit(id, &text).map(|_| ()).map_err(|e| e.to_string())
            }
            (RuleScope::Account, _, Some(b)) => b
                .edit_rule(id, &text)
                .map(|_| ())
                .map_err(|e| e.to_string()),
            _ => Err("決まりごとの保存場所を開けません".to_string()),
        };
        if r.is_ok() {
            self.editing = None;
        }
        self.result(
            r,
            "決まりごとを編集しました（起動中の Main session に知らせます）",
        );
        self.reload(cx);
        cx.notify();
    }

    fn remove(&mut self, scope: RuleScope, id: i64, cx: &mut Context<Self>) {
        let r = match (scope, &self.common_db, &self.board) {
            (RuleScope::Common, Some(c), _) => c.remove(id).map_err(|e| e.to_string()),
            (RuleScope::Account, _, Some(b)) => b.remove_rule(id).map_err(|e| e.to_string()),
            _ => Err("決まりごとの保存場所を開けません".to_string()),
        };
        self.result(
            r,
            "決まりごとを削除しました（起動中の Main session に知らせます）",
        );
        if self.editing == Some((scope, id)) {
            self.editing = None;
        }
        self.reload(cx);
        cx.notify();
    }

    /// 共通の決まりごとの渡す先を変える。
    fn set_target(&mut self, id: i64, target: RuleTarget, cx: &mut Context<Self>) {
        let r = match &self.common_db {
            Some(c) => c.set_target(id, target).map_err(|e| e.to_string()),
            None => Err("決まりごとの保存場所を開けません".to_string()),
        };
        let msg = if target == RuleTarget::All {
            format!(
                "c{id} の渡す先を「すべて」にしました（起動中のエージェントに知らせ、次に起動するエージェントから claude/rules/ccc2-rules.md で読み込まれます。サブエージェントにも届きます）"
            )
        } else {
            format!(
                "c{id} の渡す先を「{}」にしました（起動中のエージェントに知らせ、次の起動から役割の説明に入ります）",
                target.label()
            )
        };
        self.result(r, &msg);
        self.reload(cx);
        cx.notify();
    }

    /// このアカウントの決まりごとの渡す先を変える（Main / すべて）。
    fn set_account_target(&mut self, id: i64, target: RuleTarget, cx: &mut Context<Self>) {
        let r = match &self.board {
            Some(b) => b.set_rule_target(id, target).map_err(|e| e.to_string()),
            None => Err("決まりごとの保存場所を開けません".to_string()),
        };
        self.result(
            r,
            &format!(
                "a{id} の渡す先を「{}」にしました（起動中の Main session に知らせ、次に起動するエージェントから効きます）",
                target.label()
            ),
        );
        self.reload(cx);
        cx.notify();
    }

    fn remove_memo(&mut self, id: i64, cx: &mut Context<Self>) {
        let r = match &self.board {
            Some(b) => b.remove_memo(id).map_err(|e| e.to_string()),
            None => Err("短期の記憶の保存場所を開けません".to_string()),
        };
        self.result(r, "短期の記憶を削除しました");
        self.reload(cx);
        cx.notify();
    }

    fn save_recall(&mut self, text: Option<String>, cx: &mut Context<Self>) {
        let text = text.unwrap_or_else(|| self.recall.read(cx).text());
        let Some(n) = text
            .trim()
            .parse::<usize>()
            .ok()
            .filter(|n| RECALL_RANGE.contains(n))
        else {
            self.note = Some((
                false,
                format!(
                    "文字数は {} から {} までの数で書いてください",
                    RECALL_RANGE.start(),
                    RECALL_RANGE.end()
                ),
            ));
            cx.notify();
            return;
        };
        match Config::update_account(&self.account, |a| a.main_recall_chars = n) {
            Ok(a) => {
                if let Some(o) = cx.global::<super::workspace::Workspace>().open.get(&a.id) {
                    let _ = o.tx.send(Cmd::AccountUpdated(Box::new(a)));
                }
                self.recall_chars = n;
                self.note = Some((
                    true,
                    format!(
                        "直近の会話を {n} 文字まで渡します（次に Main session を起動するときから）"
                    ),
                ));
            }
            Err(e) => self.note = Some((false, format!("設定を保存できません: {e}"))),
        }
        cx.notify();
    }

    fn save_grace(&mut self, text: Option<String>, cx: &mut Context<Self>) {
        let text = text.unwrap_or_else(|| self.grace.read(cx).text());
        let Some(n) = text.trim().parse::<u64>().ok().filter(|n| *n <= 600) else {
            self.note = Some((false, "猶予は 0 から 600 までの秒数で書いてください".into()));
            cx.notify();
            return;
        };
        match Config::update_account(&self.account, |a| a.main_send_grace_secs = n) {
            Ok(a) => {
                if let Some(o) = cx.global::<super::workspace::Workspace>().open.get(&a.id) {
                    let _ = o.tx.send(Cmd::AccountUpdated(Box::new(a)));
                }
                self.grace_secs = n;
                self.note = Some((
                    true,
                    if n == 0 {
                        "入力をすぐ Main session に渡します".to_string()
                    } else {
                        format!("入力を {n} 秒待ってから Main session に渡します")
                    },
                ));
            }
            Err(e) => self.note = Some((false, format!("設定を保存できません: {e}"))),
        }
        cx.notify();
    }

    /// 止まっている間もキャッシュを保つかを切り替える（docs/ccc2-cache-keepalive.md）。
    fn toggle_keepalive(&mut self, cx: &mut Context<Self>) {
        let on = !self.keepalive_on;
        match Config::update_account(&self.account, |a| a.cache_keepalive = on) {
            Ok(a) => {
                if let Some(o) = cx.global::<super::workspace::Workspace>().open.get(&a.id) {
                    let _ = o.tx.send(Cmd::AccountUpdated(Box::new(a)));
                }
                self.keepalive_on = on;
                self.note = Some((
                    true,
                    if on {
                        "止まっている間もキャッシュを保ちます".to_string()
                    } else {
                        "止まっている間のキャッシュを保つ入力を送りません".to_string()
                    },
                ));
            }
            Err(e) => self.note = Some((false, format!("設定を保存できません: {e}"))),
        }
        cx.notify();
    }

    fn save_keepalive_hours(&mut self, text: Option<String>, cx: &mut Context<Self>) {
        let text = text.unwrap_or_else(|| self.keepalive.read(cx).text());
        let Some(n) = text.trim().parse::<u64>().ok().filter(|n| *n <= 72) else {
            self.note = Some((false, "上限は 0 から 72 までの時間で書いてください".into()));
            cx.notify();
            return;
        };
        match Config::update_account(&self.account, |a| a.cache_keepalive_hours = n) {
            Ok(a) => {
                if let Some(o) = cx.global::<super::workspace::Workspace>().open.get(&a.id) {
                    let _ = o.tx.send(Cmd::AccountUpdated(Box::new(a)));
                }
                self.keepalive_hours = n;
                self.note = Some((
                    true,
                    if n == 0 {
                        "キャッシュを保つ入力を送りません".to_string()
                    } else {
                        format!("最後の入力から {n} 時間まで、キャッシュを保ちます")
                    },
                ));
            }
            Err(e) => self.note = Some((false, format!("設定を保存できません: {e}"))),
        }
        cx.notify();
    }

    /// 開発・画面確認用（`settings-memory <命令>`）: `add-common …` / `add …` / `edit a3` / `del a3` / `recall 5000` /
    /// `target c3 epic`（渡す先を main / epic / both に）/ `new-target both`（足す共通の決まりごとの渡す先）。
    pub fn dev_command(&mut self, line: &str, cx: &mut Context<Self>) {
        let (cmd, rest) = line.split_once(' ').unwrap_or((line, ""));
        let item = |list: &[MemoryItem], r: &str, p: char| {
            memory::parse_item_ref(r, p).and_then(|id| list.iter().find(|i| i.id == id).cloned())
        };
        match cmd {
            "add-common" => self.add(RuleScope::Common, Some(rest.to_string()), cx),
            "add" => self.add(RuleScope::Account, Some(rest.to_string()), cx),
            "recall" => self.save_recall(Some(rest.to_string()), cx),
            "grace" => self.save_grace(Some(rest.to_string()), cx),
            "keepalive" => self.toggle_keepalive(cx),
            "keepalive-hours" => self.save_keepalive_hours(Some(rest.to_string()), cx),
            "target" => {
                let (r, t) = rest.split_once(' ').unwrap_or((rest, ""));
                if let Some(id) = memory::parse_item_ref(r, 'c') {
                    self.set_target(id, RuleTarget::from_key(t.trim()), cx)
                }
            }
            "new-target" => self.new_target = RuleTarget::from_key(rest.trim()),
            // import <番号> all|main [common]: profile の候補（0 始まり）を決まりごとに足す（既定はこのアカウント）/ retire <profile からの相対パス>
            "import" => {
                let mut w = rest.split_whitespace();
                let (n, t) = (w.next().unwrap_or(""), w.next().unwrap_or("all"));
                let scope = if w.next() == Some("common") {
                    RuleScope::Common
                } else {
                    RuleScope::Account
                };
                let cands =
                    crate::profile::import_candidates(&Paths::for_account(&self.account).profile());
                if let Some(c) = n.parse::<usize>().ok().and_then(|n| cands.get(n)) {
                    self.import(scope, &c.text.clone(), RuleTarget::from_key(t), cx)
                }
            }
            // atarget a3 main|all: このアカウントの決まりごとの渡す先
            "atarget" => {
                let (r, t) = rest.split_once(' ').unwrap_or((rest, ""));
                if let Some(id) = memory::parse_item_ref(r, 'a') {
                    self.set_account_target(id, RuleTarget::from_key(t.trim()), cx)
                }
            }
            "retire" => self.retire(rest.trim(), cx),
            "edit" if rest.starts_with('c') => {
                if let Some(i) = item(&self.common.clone(), rest, 'c') {
                    self.start_edit(RuleScope::Common, &i, cx)
                }
            }
            "edit" => {
                if let Some(i) = item(&self.rules.clone(), rest, 'a') {
                    self.start_edit(RuleScope::Account, &i, cx)
                }
            }
            "del" => {
                if let Some(id) = memory::parse_item_ref(rest, 'a') {
                    self.remove(RuleScope::Account, id, cx)
                }
            }
            _ => eprintln!("ccc2: unknown memory command: {cmd}"),
        }
        cx.notify();
    }

    // ---- 描画 ------------------------------------------------------------

    fn rule_list(
        &self,
        scope: RuleScope,
        items: &[MemoryItem],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tag = match scope {
            RuleScope::Common => "c",
            RuleScope::Account => "a",
        };
        let mut rows = div().flex().flex_col().gap_1();
        if items.is_empty() {
            rows = rows.child(empty());
        }
        for item in items {
            let id = item.id;
            if self.editing == Some((scope, id)) {
                rows = rows.child(
                    div()
                        .flex()
                        .items_start()
                        .gap_2()
                        .child(div().flex_1().child(self.edit_text.clone()))
                        .child(button(
                            &format!("rule-save-{tag}{id}"),
                            "保存",
                            theme::accent(),
                            cx.listener(|this, _, _, cx| this.save_edit(None, cx)),
                        ))
                        .child(button(
                            &format!("rule-cancel-{tag}{id}"),
                            "キャンセル",
                            theme::dim(),
                            cx.listener(|this, _, _, cx| {
                                this.editing = None;
                                cx.notify();
                            }),
                        )),
                );
                continue;
            }
            let it = item.clone();
            rows = rows.child(
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(theme::card())
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(theme::muted())
                            .child(format!("{tag}{id}")),
                    )
                    .child(div().flex_1().min_w_0().child(item.text.clone()))
                    .child(match scope {
                        RuleScope::Common => self.target_picker(
                            &format!("rule-target-{id}"),
                            &RuleTarget::ALL,
                            item.target,
                            cx,
                            move |this, t, cx| this.set_target(id, t, cx),
                        ),
                        RuleScope::Account => self.target_picker(
                            &format!("rule-atarget-{id}"),
                            &memory::ACCOUNT_TARGETS,
                            item.target,
                            cx,
                            move |this, t, cx| this.set_account_target(id, t, cx),
                        ),
                    })
                    .child(button(
                        &format!("rule-edit-{tag}{id}"),
                        "編集",
                        theme::dim(),
                        cx.listener(move |this, _, _, cx| this.start_edit(scope, &it, cx)),
                    ))
                    .child(button(
                        &format!("rule-del-{tag}{id}"),
                        "削除",
                        theme::danger(),
                        cx.listener(move |this, _, _, cx| this.remove(scope, id, cx)),
                    )),
            );
        }
        let (input, add_id) = match scope {
            RuleScope::Common => (self.new_common.clone(), "rule-add-common"),
            RuleScope::Account => (self.new_rule.clone(), "rule-add-account"),
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(rows)
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .child(div().flex_1().child(input))
                    .child(match scope {
                        RuleScope::Common => self.target_picker(
                            "rule-new-target",
                            &RuleTarget::ALL,
                            self.new_target,
                            cx,
                            |this, t, cx| {
                                this.new_target = t;
                                cx.notify();
                            },
                        ),
                        RuleScope::Account => self.target_picker(
                            "rule-new-atarget",
                            &memory::ACCOUNT_TARGETS,
                            self.new_rule_target,
                            cx,
                            |this, t, cx| {
                                this.new_rule_target = t;
                                cx.notify();
                            },
                        ),
                    })
                    .child(button(
                        add_id,
                        "追加",
                        theme::accent(),
                        cx.listener(move |this, _, _, cx| this.add(scope, None, cx)),
                    )),
            )
            .into_any_element()
    }

    /// 渡す先を選ぶ 3 つの札（Main / Epic Agent / 両方）。選んでいるものを強調する。
    fn target_picker(
        &self,
        id: &str,
        choices: &[RuleTarget],
        current: RuleTarget,
        cx: &mut Context<Self>,
        on_pick: impl Fn(&mut Self, RuleTarget, &mut Context<Self>) + Clone + 'static,
    ) -> AnyElement {
        let mut row = div().flex().flex_shrink_0().items_center().gap(px(2.));
        for &t in choices {
            let on = t == current;
            let f = on_pick.clone();
            row = row.child(
                div()
                    .id(gpui::SharedString::from(format!("{id}-{}", t.key())))
                    .px(px(6.))
                    .py(px(1.))
                    .rounded_md()
                    .text_xs()
                    .border_1()
                    .border_color(if on { theme::accent() } else { theme::border() })
                    .text_color(if on { theme::text() } else { theme::dim() })
                    .when(on, |d| d.bg(theme::card_selected()))
                    .cursor_pointer()
                    .child(t.label())
                    .on_click(cx.listener(move |this, _, _, cx| f(this, t, cx))),
            );
        }
        row.into_any_element()
    }

    /// profile の CLAUDE.md・rules を決まりごとに移す欄（docs/ccc2-profile-skills-design.md 3.4）。
    /// 見出しごとの候補を、渡す先「すべて」か「Main」の共通の決まりごとに足し、済んだファイルを profile から外す。
    fn import_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let paths = Paths::for_account(&self.account);
        let cands = crate::profile::import_candidates(&paths.profile());
        if cands.is_empty() {
            return div().into_any_element();
        }
        let mut rows = div().flex().flex_col().gap_1();
        let mut last_source = String::new();
        for (n, c) in cands.iter().enumerate() {
            if c.source != last_source {
                last_source = c.source.clone();
                let rel = c.source.clone();
                rows = rows.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .mt_1()
                        .child(
                            div()
                                .flex_1()
                                .font_family(theme::mono())
                                .text_xs()
                                .child(format!("profile/{}", c.source)),
                        )
                        .child(button(
                            &format!("import-retire-{n}"),
                            "移し終えたので profile から外す",
                            theme::dim(),
                            cx.listener(move |this, _, _, cx| this.retire(&rel, cx)),
                        )),
                );
            }
            let in_common = self
                .common
                .iter()
                .chain(self.rules.iter())
                .any(|i| i.text.trim() == c.text.trim());
            let mut row = div()
                .flex()
                .items_start()
                .gap_2()
                .px_2()
                .py_1()
                .rounded_md()
                .bg(theme::card())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .child(c.text.lines().take(6).collect::<Vec<_>>().join("\n")),
                );
            if in_common {
                row = row.child(
                    div()
                        .text_xs()
                        .text_color(theme::ok())
                        .child("決まりごとにあります"),
                );
            } else {
                for (scope, t) in [
                    (RuleScope::Account, RuleTarget::All),
                    (RuleScope::Account, RuleTarget::Main),
                    (RuleScope::Common, RuleTarget::All),
                    (RuleScope::Common, RuleTarget::Main),
                ] {
                    let text = c.text.clone();
                    let place = match scope {
                        RuleScope::Common => "共通",
                        RuleScope::Account => "このアカウント",
                    };
                    row = row.child(button(
                        &format!("import-{n}-{place}-{}", t.key()),
                        &format!("{place}（{}）に足す", t.label()),
                        if t == RuleTarget::All {
                            theme::accent()
                        } else {
                            theme::dim()
                        },
                        cx.listener(move |this, _, _, cx| this.import(scope, &text, t, cx)),
                    ));
                }
            }
            rows = rows.child(row);
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_title(&format!(
                "profile の CLAUDE.md・rules（{}）を決まりごとに移す",
                self.label
            )))
            .child(hint(
                "このアカウントの profile に置いた CLAUDE.md・rules です。見出しごとに、共通の決まりごとに足せます（足す前に直したいときは、足した後に「編集」で直します）。秘密・コマンドの禁止は、文に加えて profile/settings.json の permissions.deny にも書くと確実です。移し終えたファイルは「profile から外す」で logs/ に移します（消しません）。",
            ))
            .child(rows)
            .into_any_element()
    }

    fn import(&mut self, scope: RuleScope, text: &str, target: RuleTarget, cx: &mut Context<Self>) {
        let r = match (scope, &self.common_db, &self.board) {
            (RuleScope::Common, Some(c), _) => {
                c.add(text, target).map(|_| ()).map_err(|e| e.to_string())
            }
            (RuleScope::Account, _, Some(b)) => b
                .add_rule_to(text, target)
                .map(|_| ())
                .map_err(|e| e.to_string()),
            _ => Err("決まりごとの保存場所を開けません".to_string()),
        };
        let place = match scope {
            RuleScope::Common => "共通",
            RuleScope::Account => "このアカウント",
        };
        self.result(
            r,
            &format!(
                "{place}の決まりごと（渡す先: {}）に足しました",
                target.label()
            ),
        );
        self.reload(cx);
        cx.notify();
    }

    fn retire(&mut self, rel: &str, cx: &mut Context<Self>) {
        let r = crate::profile::retire_profile_file(&Paths::for_account(&self.account), rel);
        self.note = Some(match r {
            Ok(to) => (
                true,
                format!(
                    "profile/{rel} を {} に移しました（次に起動するエージェントから読み込まれません）",
                    to.display()
                ),
            ),
            Err(e) => (false, e),
        });
        cx.notify();
    }

    fn memo_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut rows = div().flex().flex_col().gap_1();
        if self.memos.is_empty() {
            rows = rows.child(empty());
        }
        for m in &self.memos {
            let id = m.id;
            rows = rows.child(
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(theme::card())
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(theme::muted())
                            .child(format!("m{id}")),
                    )
                    .child(div().flex_1().min_w_0().child(m.text.clone()))
                    .child(button(
                        &format!("memo-del-{id}"),
                        "削除",
                        theme::danger(),
                        cx.listener(move |this, _, _, cx| this.remove_memo(id, cx)),
                    )),
            );
        }
        rows.into_any_element()
    }
}

fn empty() -> AnyElement {
    div()
        .text_xs()
        .text_color(theme::muted())
        .child("まだありません")
        .into_any_element()
}

/// 説明の文（最初の 1 文だけを出し、続きは「?」の吹き出しへ）。
fn hint(s: &str) -> AnyElement {
    super::components::help_text(s)
}

impl Render for MemoryEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let common = self.common.clone();
        let rules = self.rules.clone();
        let note = self.note.clone();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(section_title("Main session の記憶"))
            .child(hint(
                "Main session は起動し直すたびに新しい会話で始まります。起動のときに、決まりごと・短期の記憶・直近の会話を渡します。決まりごとを変えると、起動中の Main session にも知らせます。",
            ))
            .when_some(note, |d, (ok, s)| {
                d.child(
                    div()
                        .px_3()
                        .py_2()
                        .rounded_md()
                        .border_1()
                        .border_color(if ok { theme::ok() } else { theme::danger() })
                        .child(s),
                )
            })
            .child(section_title(&format!(
                "決まりごと（アカウント共通・{} / {MAX_RULES} 件）",
                common.len()
            )))
            .child(hint(
                "すべてのアカウントで使います。1 件ごとに渡す先を選びます（Main: Main session だけ／Epic Agent: 普通の Epic と手動の Epic の Epic Agent だけ／両方: Main と Epic Agent。この 3 つは役割の説明に入れるので、Main や Epic Agent が起こすサブエージェントには届きません／すべて: サブエージェントにも届くよう、各アカウントの claude/rules/ccc2-rules.md に書き出します。直すと次に起動するエージェントから効きます）。Epic Agent には起動・再起動・開き直しのたびに、そのときの一覧を役割の説明に追加して渡します。上のレベルのアカウントで知った内容は書かないでください（下のレベルのアカウントにも見えます）。Main session からは書けません。",
            ))
            .child(self.rule_list(RuleScope::Common, &common, cx))
            .child(section_title(&format!(
                "決まりごと（{}・{} / {MAX_RULES} 件）",
                self.label,
                rules.len()
            )))
            .child(hint(
                "渡す先は Main（このアカウントの Main session だけ。役割の説明に入れる）か すべて（このアカウントの Main・Epic Agent とそのサブエージェントが読むよう、claude/rules/ccc2-rules.md に書き出す。次に起動するエージェントから効く）です。Main session も、人間が承諾・指示したときだけ書きます。",
            ))
            .child(self.rule_list(RuleScope::Account, &rules, cx))
            .child(self.import_section(cx))
            .child(section_title(&format!(
                "短期の記憶（{}・{} / {MAX_MEMOS} 件）",
                self.label,
                self.memos.len()
            )))
            .child(hint(
                "Main session がまだ終わっていないことを書き、終わったら自分で削除します。",
            ))
            .child(self.memo_list(cx))
            .child(section_title("起動のときに渡す直近の会話"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(140.)).child(self.recall.clone()))
                    .child(div().min_w_0().text_xs().text_color(theme::dim()).child(format!(
                        "文字まで（新しい方から。今は {}・既定は {DEFAULT_RECALL_CHARS}）",
                        self.recall_chars
                    )))
                    .child(button(
                        "recall-save",
                        "保存",
                        theme::accent(),
                        cx.listener(|this, _, _, cx| this.save_recall(None, cx)),
                    )),
            )
            .child(hint(
                "直近の会話の記憶を消すには、メインの画面の Main の欄の ☰ から「直近の会話の記憶を消す…」を選びます。",
            ))
            .child(section_title("Main session に入力を渡すまでの猶予"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(140.)).child(self.grace.clone()))
                    .child(div().min_w_0().text_xs().text_color(theme::dim()).child(format!(
                        "秒（今は {}・既定は {DEFAULT_SEND_GRACE_SECS}・0 ですぐ渡す）",
                        self.grace_secs
                    )))
                    .child(button(
                        "grace-save",
                        "保存",
                        theme::accent(),
                        cx.listener(|this, _, _, cx| this.save_grace(None, cx)),
                    )),
            )
            .child(hint(
                "入力欄から送った入力は、この間だけ送信待ちに置き、取り消して入力欄に戻せます。",
            ))
            .child(section_title("止まっている間もプロンプトのキャッシュを保つ"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(toggle(
                        "keepalive-toggle",
                        "キャッシュを保つ",
                        self.keepalive_on,
                        cx.listener(|this, _, _, cx| this.toggle_keepalive(cx)),
                    ))
                    .child(div().w(px(100.)).child(self.keepalive.clone()))
                    .child(div().min_w_0().text_xs().text_color(theme::dim()).child(format!(
                        "時間まで（最後の入力から。今は {}・既定は {DEFAULT_KEEPALIVE_HOURS}）",
                        self.keepalive_hours
                    )))
                    .child(button(
                        "keepalive-save",
                        "保存",
                        theme::accent(),
                        cx.listener(|this, _, _, cx| this.save_keepalive_hours(None, cx)),
                    )),
            )
            .child(hint(
                "Main session・Epic Agent が止まって 50 分たつと、[ccc] keepalive を送ってキャッシュ（保持 1 時間）が切れないようにします。切れた後の書き直しより安く済みます。Project ごとに Epic Agent の分を切れます（Project の編集）。",
            ))
    }
}

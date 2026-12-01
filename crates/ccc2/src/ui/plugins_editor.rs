//! 設定ウィンドウの「plugin」（アカウントごと。docs/ccc2-plugins.md）。
//!
//! ```text
//! ┌ plugin（アカウント: 会社・レベル A）                                                    ┐
//! │ 確認待ち                                                                                 │
//! │ ┌ P3 acme-bridge@acme-market を入れる（Main session から）  [中身] [承認] [拒否]        ┐ │
//! │ │ 理由・出どころ・出す先・レベル・起動し直しの要否・skill・command・hooks の全文・同梱の MCP │ │
//! │ └──────────────────────────────────────────────────────────────────┘ │
//! │ 起動し直し: P3 を済ませました。動いている Main session を起動し直しますか？ [いま] [次から] │
//! │ 使っている plugin                                                                        │
//! │ acme-bridge@acme-market 0.6.0  [出す先: 両方] [MCP: 入] [レベル A] [中身] [外す]         │
//! │ 入れる: [name@marketplace        ] [確認を作る]                                          │
//! │ marketplace を足す（ネットワークを使う）: [owner/repo か URL     ] [足す]                │
//! └─────────────────────────────────────────────────────────────────────────┘
//! ```
//! - Main session の道具が作った依頼も、ここで「入れる」で作った依頼も、同じ確認（中身・hooks の全文）を通る
//! - 承認すると裏のスレッドで入れ（plugins.rs）、済んだら起動し直すかを聞く（D9）
//! - レベルは人間だけが変える（台帳は全アカウント共通。上げると下のアカウントの束から外れる）

use super::components::{button, chip, section_title};
use super::text_input::{TextInput, input};
use super::theme;
use crate::config::{Account, Paths};
use crate::orchestrator::Cmd;
use ccc2_board::plugins::request::{NewPluginRequest, PluginRequest, RequestState};
use ccc2_board::plugins::{
    Catalog, CatalogEntry, PluginOp, Selection, Target, Use, bundle, inspect, root_of, source,
    usable,
};
use ccc2_board::{Board, Level};
use gpui::{AnyElement, Context, Entity, FontWeight, Window, div, prelude::*, px};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

/// 使っている plugin の 1 行。
#[derive(Clone)]
struct Row {
    u: Use,
    entry: Option<CatalogEntry>,
    /// 束に入らない理由
    reason: Option<String>,
}

pub struct PluginsEditor {
    account: Option<Account>,
    paths: Option<Paths>,
    level: Level,
    tx: Option<Sender<Cmd>>,
    requests: Vec<PluginRequest>,
    restart: Vec<PluginRequest>,
    recent: Vec<PluginRequest>,
    rows: Vec<Row>,
    /// 中身を開いている依頼・plugin
    open_detail: Option<String>,
    rejecting: Option<i64>,
    confirm_remove: Option<String>,
    note: Option<(bool, String)>,
    /// 裏のスレッドの結果（次の読み直しで知らせに出す）
    bg: Arc<Mutex<Vec<(bool, String)>>>,
    reject_reason: Entity<TextInput>,
    add_name: Entity<TextInput>,
    mkt_source: Entity<TextInput>,
}

fn level_of(a: &Account) -> Level {
    // 起動時に固定したレベル（設定ファイルを書き換えても上げない）
    crate::levels::level_of(&a.id).unwrap_or(a.level)
}

impl PluginsEditor {
    pub fn new(cx: &mut Context<Self>) -> Self {
        PluginsEditor {
            account: None,
            paths: None,
            level: Level::B,
            tx: None,
            requests: vec![],
            restart: vec![],
            recent: vec![],
            rows: vec![],
            open_detail: None,
            rejecting: None,
            confirm_remove: None,
            note: None,
            bg: Arc::default(),
            reject_reason: input(cx, "拒否の理由（任意）"),
            add_name: input(cx, "name@marketplace（plugin の名前）"),
            mkt_source: input(cx, "owner/repo・git の URL・手元のパス"),
        }
    }

    /// 選んでいるアカウントを合わせて読み直す（設定ウィンドウの定期の読み直しから。この欄を出しているときだけ）。
    pub fn set_account(&mut self, a: &Account, tx: Option<Sender<Cmd>>, cx: &mut Context<Self>) {
        if self.account.as_ref().map(|x| &x.id) != Some(&a.id) {
            self.open_detail = None;
            self.rejecting = None;
            self.confirm_remove = None;
            self.note = None;
        }
        self.paths = Some(Paths::for_account(&a.id));
        self.level = level_of(a);
        self.account = Some(a.clone());
        self.tx = tx;
        if let Some(n) = self.bg.lock().unwrap().pop() {
            self.note = Some(n);
        }
        self.reload();
        cx.notify();
    }

    fn board(&self) -> Option<Board> {
        Board::open(&self.paths.as_ref()?.board_db()).ok()
    }

    fn reload(&mut self) {
        let Some(paths) = self.paths.clone() else {
            return;
        };
        if let Some(b) = self.board() {
            self.requests = b.plugin_requests_active().unwrap_or_default();
            self.restart = b.plugin_restart_questions().unwrap_or_default();
            self.recent = b
                .plugin_requests_recent(5)
                .unwrap_or_default()
                .into_iter()
                .filter(|r| !matches!(r.state, RequestState::Open | RequestState::Approved))
                .collect();
        }
        let Some(root) = root_of(&paths.dir) else {
            return;
        };
        let cat = Catalog::load(&root).unwrap_or_default();
        let sel = Selection::load(&paths.dir).unwrap_or_default();
        self.rows = sel
            .plugins
            .iter()
            .map(|u| {
                let r = usable(&cat, u, self.level);
                Row {
                    u: u.clone(),
                    entry: cat.plugins.get(&u.id).cloned(),
                    reason: r.reason(),
                }
            })
            .collect();
    }

    fn ok(&mut self, s: impl Into<String>) {
        self.note = Some((true, s.into()));
    }
    fn err(&mut self, s: impl Into<String>) {
        self.note = Some((false, s.into()));
    }

    /// 承認: 裏のスレッドで入れる・外す（ネットワークを使うことがある）。
    fn approve(&mut self, id: i64, cx: &mut Context<Self>) {
        let (Some(a), Some(paths)) = (self.account.clone(), self.paths.clone()) else {
            return;
        };
        let Some(b) = self.board() else {
            return self.err("Task Board を開けません");
        };
        let r = match b.approve_plugin_request(id) {
            Ok(r) => r,
            Err(e) => return self.err(e.to_string()),
        };
        self.ok(format!("{} を承認しました。作業しています…", r.label()));
        let level = self.level;
        let bg = self.bg.clone();
        std::thread::spawn(move || {
            let acc = crate::plugins::Account {
                id: &a.id,
                paths: &paths,
                level,
                gateway: a.mcp_gateway,
            };
            let res = crate::plugins::apply(&acc, &r);
            let Ok(b) = Board::open(&paths.board_db()) else {
                return;
            };
            let (ok, text) = match res {
                Ok(t) => (true, t),
                Err(e) => (false, e),
            };
            let _ = b.finish_plugin_request(r.id, ok, &text, crate::launch::MAIN);
            bg.lock().unwrap().push((
                ok,
                if ok {
                    format!("{}: {text}", r.label())
                } else {
                    format!("{} は失敗しました: {text}", r.label())
                },
            ));
        });
        self.reload();
        cx.notify();
    }

    fn reject(&mut self, id: i64, cx: &mut Context<Self>) {
        let reason = self.reject_reason.read(cx).text();
        if let Some(b) = self.board() {
            match b.reject_plugin_request(id, &reason, crate::launch::MAIN) {
                Ok(r) => self.ok(format!(
                    "{} を拒否しました（Main session に伝えます）",
                    r.label()
                )),
                Err(e) => self.err(e.to_string()),
            }
        }
        self.reject_reason.update(cx, |t, cx| t.clear(cx));
        self.rejecting = None;
        self.reload();
        cx.notify();
    }

    /// 起動し直しの答え（D9）。
    fn answer_restart(&mut self, id: i64, now: bool, cx: &mut Context<Self>) {
        if let Some(b) = self.board() {
            let _ = b.answer_plugin_restart(id, now);
        }
        if now {
            match &self.tx {
                Some(tx) => {
                    let _ = tx.send(Cmd::RestartMain);
                    self.ok("Main session を起動し直します");
                }
                None => {
                    self.err("このアカウントを ccc2 で開いていないので、次に開いたときから効きます")
                }
            }
        } else {
            self.ok("次に Main session を起動するときから効きます");
        }
        self.reload();
        cx.notify();
    }

    /// 人間が直接変える（選び・台帳のレベル）。変えたら束を作り直す。
    fn change(
        &mut self,
        f: impl FnOnce(&mut Selection, &mut Catalog) -> Result<String, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(paths) = self.paths.clone() else {
            return;
        };
        let Some(root) = root_of(&paths.dir) else {
            return;
        };
        let res = (|| {
            let mut sel = Selection::load(&paths.dir)?;
            let mut cat = Catalog::load(&root)?;
            let before = cat.clone();
            let text = f(&mut sel, &mut cat)?;
            sel.save(&paths.dir)?;
            if cat != before {
                cat.save(&root)?;
            }
            let gw = self
                .account
                .as_ref()
                .filter(|a| a.mcp_gateway)
                .map(|a| a.id.clone());
            bundle::rebuild(&root, &paths.dir, self.level, gw.as_deref())?;
            crate::gateway::reload(&paths);
            Ok::<_, String>(text)
        })();
        match res {
            Ok(t) => self.ok(format!(
                "{t}（Epic Agent は次に起動するときから。Main session は起動し直すと効きます）"
            )),
            Err(e) => self.err(e),
        }
        self.reload();
        cx.notify();
    }

    /// 「入れる」: 確認（依頼）を作る。承認は同じ欄で行う。
    fn add(&mut self, cx: &mut Context<Self>) {
        let key = self.add_name.read(cx).text().trim().to_string();
        let (Some(paths), Some(b)) = (self.paths.clone(), self.board()) else {
            return;
        };
        let Some(root) = root_of(&paths.dir) else {
            return;
        };
        let res = (|| {
            let cat = Catalog::load(&root)?;
            let cands = source::visible_candidates(&root, &paths.dir, &cat, self.level);
            let c = source::resolve(&cands, &key)?;
            b.add_plugin_request(&NewPluginRequest {
                op: Some(PluginOp::Install),
                plugin: c.key(),
                target: Target::Both.as_str().into(),
                reason: "人間が画面で入れる".into(),
                source: c.from.as_str().into(),
                detail: source::install_detail(
                    &paths.dir,
                    &cat,
                    self.level,
                    &c,
                    Target::Both,
                    "人間が画面で入れる",
                ),
            })
            .map_err(|e| e.to_string())
        })();
        match res {
            Ok(r) => {
                self.ok(format!(
                    "{} の確認を作りました。中身を見て承認してください",
                    r.label()
                ));
                self.open_detail = Some(r.label());
                self.add_name.update(cx, |t, cx| t.clear(cx));
            }
            Err(e) => self.err(e),
        }
        self.reload();
        cx.notify();
    }

    /// marketplace を store に足す（ネットワークを使う。裏のスレッド）。
    fn add_marketplace(&mut self, cx: &mut Context<Self>) {
        let src = self.mkt_source.read(cx).text().trim().to_string();
        if src.is_empty() {
            return;
        }
        let Some(root) = self.paths.as_ref().and_then(|p| root_of(&p.dir)) else {
            return;
        };
        let bg = self.bg.clone();
        self.ok(format!("marketplace「{src}」を足しています…"));
        self.mkt_source.update(cx, |t, cx| t.clear(cx));
        std::thread::spawn(move || {
            let _ = std::fs::create_dir_all(ccc2_board::plugins::store_dir(&root));
            let out = crate::plugins::store_marketplace_add_command(&root, &src).output();
            bg.lock().unwrap().push(match out {
                Ok(o) if o.status.success() => (true, format!("marketplace「{src}」を足しました")),
                Ok(o) => (
                    false,
                    format!(
                        "marketplace「{src}」を足せません: {}",
                        String::from_utf8_lossy(&o.stderr)
                            .chars()
                            .take(300)
                            .collect::<String>()
                    ),
                ),
                Err(e) => (false, format!("claude を動かせません: {e}")),
            });
        });
        cx.notify();
    }

    /// 開発・画面確認用の操作（`settings-plugins <cmd> <arg>`）。
    pub fn dev_command(&mut self, arg: &str, cx: &mut Context<Self>) {
        let (cmd, rest) = arg.split_once(' ').unwrap_or((arg, ""));
        let id = || ccc2_board::plugins::request::parse_request_ref(rest).unwrap_or(0);
        match cmd {
            "detail" => self.open_detail = Some(rest.trim().to_string()),
            "approve" => self.approve(id(), cx),
            "reject" => self.reject(id(), cx),
            "restart-later" => self.answer_restart(id(), false, cx),
            "add" => {
                self.add_name
                    .update(cx, |t, cx| t.set_text(rest.trim(), cx));
                self.add(cx);
            }
            _ => eprintln!("ccc2: unknown plugins command: {arg}"),
        }
        cx.notify();
    }
}

fn hint(s: &str) -> AnyElement {
    div()
        .text_xs()
        .text_color(theme::dim())
        .child(s.to_string())
        .into_any_element()
}

/// 確認の中身（等幅で行ごとに出す。hooks の全文を崩さない）。
fn detail_box(text: &str) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .p_2()
        .rounded_md()
        .bg(theme::input_bg())
        .font_family(theme::mono())
        .text_xs()
        .children(text.lines().map(|l| {
            div().child(if l.is_empty() {
                " ".to_string()
            } else {
                l.to_string()
            })
        }))
        .into_any_element()
}

impl PluginsEditor {
    fn request_card(&self, r: &PluginRequest, cx: &mut Context<Self>) -> AnyElement {
        let id = r.id;
        let label = r.label();
        let open = self.open_detail.as_deref() == Some(label.as_str());
        let mut head = div()
            .flex()
            .items_center()
            .gap_2()
            .child(chip(&label, theme::accent()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(format!("{} を{}", r.plugin, r.op.label())),
            )
            .child(chip(r.state.label(), theme::dim()));
        let l2 = label;
        head = head.child(button(
            &format!("pl-detail-{id}"),
            if open { "中身を閉じる" } else { "中身" },
            theme::dim(),
            cx.listener(move |this, _, _, cx| {
                this.open_detail = if this.open_detail.as_deref() == Some(l2.as_str()) {
                    None
                } else {
                    Some(l2.clone())
                };
                cx.notify();
            }),
        ));
        if r.state == RequestState::Open {
            head = head
                .child(button(
                    &format!("pl-approve-{id}"),
                    "承認",
                    theme::ok(),
                    cx.listener(move |this, _, _, cx| this.approve(id, cx)),
                ))
                .child(button(
                    &format!("pl-reject-{id}"),
                    "拒否",
                    theme::danger(),
                    cx.listener(move |this, _, _, cx| {
                        this.rejecting = Some(id);
                        cx.notify();
                    }),
                ));
        }
        let mut card = div()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(theme::border())
            .bg(theme::card())
            .child(head);
        if !r.reason.is_empty() {
            card = card.child(hint(&format!("理由: {}", r.reason)));
        }
        if open {
            card = card.child(detail_box(&r.detail));
        }
        if self.rejecting == Some(id) {
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().child(self.reject_reason.clone()))
                    .child(button(
                        &format!("pl-reject-yes-{id}"),
                        "拒否する",
                        theme::danger(),
                        cx.listener(move |this, _, _, cx| this.reject(id, cx)),
                    ))
                    .child(button(
                        &format!("pl-reject-no-{id}"),
                        "やめる",
                        theme::dim(),
                        cx.listener(|this, _, _, cx| {
                            this.rejecting = None;
                            cx.notify();
                        }),
                    )),
            );
        }
        card.into_any_element()
    }

    fn restart_card(&self, r: &PluginRequest, cx: &mut Context<Self>) -> AnyElement {
        let id = r.id;
        div()
            .flex()
            .items_center()
            .gap_2()
            .p_2()
            .rounded_md()
            .bg(theme::warn_bg())
            .child(
                div().flex_1().min_w_0().child(format!(
                    "{}（{} を{}）を済ませました。動いている Main session を起動し直しますか？（Epic Agent は次に起動するときから効きます）",
                    r.label(),
                    r.plugin,
                    r.op.label()
                )),
            )
            .child(button(
                &format!("pl-restart-now-{id}"),
                "いま起動し直す",
                theme::accent(),
                cx.listener(move |this, _, _, cx| this.answer_restart(id, true, cx)),
            ))
            .child(button(
                &format!("pl-restart-later-{id}"),
                "次の起動から",
                theme::dim(),
                cx.listener(move |this, _, _, cx| this.answer_restart(id, false, cx)),
            ))
            .into_any_element()
    }

    fn plugin_row(&self, i: usize, row: &Row, cx: &mut Context<Self>) -> AnyElement {
        let id = row.u.id.clone();
        let mut r =
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .rounded_md()
                .bg(theme::card())
                .child(div().flex_1().min_w_0().font_family(theme::mono()).child(
                    match &row.entry {
                        Some(e) => format!("{}  {}", id, e.version),
                        None => id.clone(),
                    },
                ));
        if let Some(why) = &row.reason {
            r = r.child(
                div()
                    .text_xs()
                    .text_color(theme::danger())
                    .child(why.clone()),
            );
        }
        // 出す先（両方 → Main → Epic Agent の順に替える）
        let to = row.u.to;
        let a = id.clone();
        r = r.child(button(
            &format!("pl-to-{i}"),
            &format!("出す先: {}", to.label()),
            theme::dim(),
            cx.listener(move |this, _, _, cx| {
                let next = match to {
                    Target::Both => Target::Main,
                    Target::Main => Target::Worker,
                    Target::Worker => Target::Both,
                };
                let a = a.clone();
                this.change(
                    move |s, _| {
                        s.upsert(&a, next);
                        Ok(format!("{a} の出す先を {} にしました", next.label()))
                    },
                    cx,
                );
            }),
        ));
        if row.entry.as_ref().is_some_and(|e| !e.mcp.is_empty()) {
            let on = row.u.mcp;
            let a = id.clone();
            r = r.child(button(
                &format!("pl-mcp-{i}"),
                if on {
                    "同梱の MCP: 入"
                } else {
                    "同梱の MCP: 切"
                },
                theme::dim(),
                cx.listener(move |this, _, _, cx| {
                    let a = a.clone();
                    this.change(
                        move |s, _| {
                            if let Some(u) = s.plugins.iter_mut().find(|u| u.id == a) {
                                u.mcp = !on;
                            }
                            Ok(format!(
                                "{a} の同梱の MCP を{}にしました",
                                if on { "切" } else { "入" }
                            ))
                        },
                        cx,
                    );
                }),
            ));
        }
        if let Some(e) = &row.entry {
            // レベル（人間だけが変える。台帳は全アカウント共通）
            let lv = e.level;
            let a = id.clone();
            r = r.child(button(
                &format!("pl-level-{i}"),
                &format!("レベル {}", lv.label()),
                theme::violet(),
                cx.listener(move |this, _, _, cx| {
                    let next = match lv {
                        Level::B => Level::A,
                        Level::A => Level::S,
                        Level::S => Level::B,
                    };
                    let a = a.clone();
                    this.change(
                        move |_, c| {
                            let e = c.plugins.get_mut(&a).ok_or("台帳にありません")?;
                            e.level = next;
                            Ok(format!(
                                "{a} のレベルを {} にしました（全アカウントに効きます。これより低いアカウントの束からは外れます）",
                                next.label()
                            ))
                        },
                        cx,
                    );
                }),
            ));
            let key = format!("plugin:{id}");
            let k2 = key;
            r = r.child(button(
                &format!("pl-show-{i}"),
                "中身",
                theme::dim(),
                cx.listener(move |this, _, _, cx| {
                    this.open_detail = if this.open_detail.as_deref() == Some(k2.as_str()) {
                        None
                    } else {
                        Some(k2.clone())
                    };
                    cx.notify();
                }),
            ));
        }
        if self.confirm_remove.as_deref() == Some(id.as_str()) {
            let a = id.clone();
            r = r
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::danger())
                        .child("外しますか？"),
                )
                .child(button(
                    &format!("pl-rm-yes-{i}"),
                    "外す",
                    theme::danger(),
                    cx.listener(move |this, _, _, cx| {
                        this.confirm_remove = None;
                        let a = a.clone();
                        this.change(
                            move |s, _| {
                                s.remove(&a);
                                Ok(format!("{a} を外しました"))
                            },
                            cx,
                        );
                    }),
                ))
                .child(button(
                    &format!("pl-rm-no-{i}"),
                    "やめる",
                    theme::dim(),
                    cx.listener(|this, _, _, cx| {
                        this.confirm_remove = None;
                        cx.notify();
                    }),
                ));
        } else {
            let a = id.clone();
            r = r.child(button(
                &format!("pl-rm-{i}"),
                "外す",
                theme::danger(),
                cx.listener(move |this, _, _, cx| {
                    this.confirm_remove = Some(a.clone());
                    cx.notify();
                }),
            ));
        }
        let mut col = div().flex().flex_col().gap_1().child(r);
        if let Some(e) = &row.entry
            && self.open_detail.as_deref() == Some(format!("plugin:{id}").as_str())
        {
            let text = match inspect(&e.path) {
                Ok(c) => format!(
                    "- 本体: {}\n- 最初に入れたアカウント: {}\n{}",
                    e.path.display(),
                    e.first_account,
                    c.markdown()
                ),
                Err(err) => err,
            };
            col = col.child(detail_box(&text));
        }
        col.into_any_element()
    }
}

impl Render for PluginsEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let label = self
            .account
            .as_ref()
            .map(|a| a.label().to_string())
            .unwrap_or_default();
        let mut body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_title(&format!(
                "plugin（アカウント: {label}・レベル {}）",
                self.level.label()
            )))
            .child(hint(
                "Main session に「X の plugin を入れて・外して・一覧を見せて」と頼むと、ここに確認が出ます。承認すると ccc2 が入れ、束（写し）を作り直します。",
            ))
            .child(hint(
                "いつ効くか: Epic Agent は次に起動するときから。動いている Main session は起動し直すと効きます（済んだ後に聞きます）。同梱の MCP は gateway ができるまで claude が直接つなぎます。",
            ))
            .when_some(self.note.clone(), |d, (ok, s)| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(if ok { theme::ok() } else { theme::danger() })
                        .child(s),
                )
            });
        for r in self.restart.clone() {
            body = body.child(self.restart_card(&r, cx));
        }
        body = body.child(
            div()
                .mt_2()
                .font_weight(FontWeight::SEMIBOLD)
                .child(format!("確認待ち・作業中（{}）", self.requests.len())),
        );
        if self.requests.is_empty() {
            body = body.child(hint("（なし）"));
        }
        for r in self.requests.clone() {
            body = body.child(self.request_card(&r, cx));
        }
        body = body.child(
            div()
                .mt_2()
                .font_weight(FontWeight::SEMIBOLD)
                .child(format!("使っている plugin（{}）", self.rows.len())),
        );
        if self.rows.is_empty() {
            body = body.child(hint("（なし）"));
        }
        for (i, row) in self.rows.clone().iter().enumerate() {
            body = body.child(self.plugin_row(i, row, cx));
        }
        if !self.recent.is_empty() {
            body = body.child(
                div()
                    .mt_2()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("最近の依頼"),
            );
            for r in &self.recent {
                body = body.child(hint(&format!(
                    "{} {} を{}: {}{}",
                    r.label(),
                    r.plugin,
                    r.op.label(),
                    r.state.label(),
                    if r.result.is_empty() {
                        String::new()
                    } else {
                        format!("（{}）", r.result)
                    }
                )));
            }
        }
        body.child(div().mt_2().font_weight(FontWeight::SEMIBOLD).child("入れる"))
            .child(hint(
                "手元にある候補（ccc2 の台帳・このアカウントの claude に入っているもの・store の marketplace）から選びます。確認を作り、中身を見てから承認します。",
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(360.)).child(self.add_name.clone()))
                    .child(button(
                        "pl-add",
                        "確認を作る",
                        theme::accent(),
                        cx.listener(|this, _, _, cx| this.add(cx)),
                    )),
            )
            .child(div().mt_2().font_weight(FontWeight::SEMIBOLD).child("marketplace を足す"))
            .child(hint(
                "store（~/.ccc2/plugins/store）に marketplace を足します。押したときだけネットワークを使います（claude plugin marketplace add）。",
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(360.)).child(self.mkt_source.clone()))
                    .child(button(
                        "pl-mkt-add",
                        "足す",
                        theme::accent(),
                        cx.listener(|this, _, _, cx| this.add_marketplace(cx)),
                    )),
            )
    }
}

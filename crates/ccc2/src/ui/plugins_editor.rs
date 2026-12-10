//! 設定ウィンドウの「plugin」（アカウントごと。docs/ccc2-plugins.md）。
//!
//! 画面の構成は docs/ccc2-plugins.md の「設定 → plugin の画面の構成」:
//! 【要対応】（申請・起動し直しの確認・同意待ちの MCP・読めないときの理由）→ marketplace > plugin > plugin の設定
//! （plugin_tree.rs）→ marketplace を追加 → 名前で探して追加（plugin_search.rs）→ plugin に属さない MCP → アカウント全体の設定 → 最近の依頼
//! - Main session の道具が作った依頼も、ここで「入れる」で作った依頼も、同じ確認（中身・hooks の全文）を通る
//! - 更新: plugin の設定の「更新を確かめる」で、手元の新しいバージョンとの差分の確認を作る（Main session の
//!   plugin_update_request と同じ。ccc2_board::plugins::update）
//! - 承認すると裏のスレッドで入れ（plugins.rs）、済んだら起動し直すかを聞く（D9）
//! - レベルは人間だけが変える（台帳は全アカウント共通。上げると下のアカウントの束から外れる）
//! - MCP（gateway）: アカウントの mcp_gateway の入り切りと、サーバーごとの状態・つなぎ直し・同意（値は出さない）。
//!   stdio はプロセスの数と「共有」（セッションの間で 1 つのプロセスを使う。既定は切）の入り切り
//! - 移す: profile の settings.json の enabledPlugins（/plugin で入れたもの）を並べ、人間が選んだものを ccc2 の管理に移す
//!   （台帳・選びに足し、enabledPlugins から外す）。claude が持っていたトークンは移せないので、同意し直しが要ることを出す
//! - claude.ai のコネクタ: アカウントごとの入り切り（既定は入。切ると ENABLE_CLAUDEAI_MCP_SERVERS=false で起動する）

use super::components::{button, chip, section_title, toggle};
use super::plugin_search;
use super::plugin_tree::{self, Group, Item};
use super::text_input::{Down, Submitted, TextInput, Up, input, input_to};
use super::theme;
use crate::config::{Account, Config, Paths};
use crate::orchestrator::Cmd;
use ccc2_board::plugins::migrate::{self as mg, Candidate as MoveCandidate};
use ccc2_board::plugins::request::{NewPluginRequest, PluginRequest, RequestState};
use ccc2_board::plugins::{
    Catalog, CatalogEntry, Load, PluginOp, Selection, Target, Use, bundle, inspect, root_of,
    source, update, usable,
};
use ccc2_board::{Board, Level};
use ccc2_gateway::{Auth, ServerStatus, Status};
use gpui::{AnyElement, Context, Entity, FontWeight, Subscription, Window, div, prelude::*, px};
use std::collections::BTreeMap;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// gateway の状態を読み直す間（設定ウィンドウの読み直しは 0.8 秒ごとなので間引く）
const GW_EVERY: Duration = Duration::from_secs(3);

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
    /// 依頼を読めなかったときの理由（黙って「（なし）」にしないため。Epic #241）
    load_error: Option<String>,
    rows: Vec<Row>,
    /// marketplace > plugin の並び（plugin_tree.rs）
    tree: Vec<Group>,
    /// marketplace・plugin を開いているか（人間が押して変えたものだけ。無ければ既定）
    mkt_open: BTreeMap<String, bool>,
    item_open: BTreeMap<String, bool>,
    /// 最近の依頼を開いているか
    recent_open: bool,
    /// 「名前で探して追加」の候補（gateway と同じ間で読み直す。ネットワークは使わない）と、選んでいる位置・前の検索語
    cands: Vec<source::Candidate>,
    pick: usize,
    last_query: String,
    _subs: Vec<Subscription>,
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
    /// gateway の状態（動いていなければ None）と、最後に読んだ時刻
    gw: Option<Status>,
    /// gateway の入れ替えの記録（gw/replaced.json）
    gw_replaced: Option<crate::gateway::Replaced>,
    /// 今のアプリの印（読み直すときに取る。描くたびに stat しない）
    gw_current: Option<ccc2_gateway::Build>,
    gw_read: Option<Instant>,
    /// 最後に始めた同意の認可の URL（ブラウザが開けないときに貼り戻すため）
    consent_url: Arc<Mutex<Option<String>>>,
    finish_url: Entity<TextInput>,
    /// /plugin で入れた plugin（移す候補）と、人間が選んだもの・移した後の出す先・移した結果の文
    moves: Vec<MoveCandidate>,
    move_pick: std::collections::BTreeSet<String>,
    move_to: Target,
    move_note: Option<String>,
}

fn level_of(a: &Account) -> Level {
    // 起動時に固定したレベル（設定ファイルを書き換えても上げない）
    crate::levels::level_of(&a.id).unwrap_or(a.level)
}

impl PluginsEditor {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let add_name = input_to(
            cx,
            "名前・説明・marketplace の一部で探す（↑↓ で選び ↩ で確認へ）",
            "確認して追加",
        );
        let subs = vec![
            cx.subscribe(&add_name, |this, _, ev: &Submitted, cx| {
                this.search_enter(ev.0.clone(), cx)
            }),
            // 打つたびに候補を絞り直す（語が変わったら選びを先頭に戻す）
            cx.observe(&add_name, |this: &mut Self, input, cx| {
                let q = input.read(cx).text();
                if q != this.last_query {
                    this.last_query = q;
                    this.pick = 0;
                }
                cx.notify()
            }),
        ];
        PluginsEditor {
            account: None,
            paths: None,
            level: Level::B,
            tx: None,
            requests: vec![],
            restart: vec![],
            recent: vec![],
            load_error: None,
            rows: vec![],
            tree: vec![],
            mkt_open: BTreeMap::new(),
            item_open: BTreeMap::new(),
            recent_open: false,
            cands: vec![],
            pick: 0,
            last_query: String::new(),
            _subs: subs,
            open_detail: None,
            rejecting: None,
            confirm_remove: None,
            note: None,
            bg: Arc::default(),
            reject_reason: input(cx, "拒否の理由（任意）"),
            add_name,
            mkt_source: input(cx, "owner/repo・git の URL・手元のパス"),
            gw: None,
            gw_replaced: None,
            gw_current: None,
            gw_read: None,
            consent_url: Arc::default(),
            finish_url: input(
                cx,
                "ブラウザが戻った先の URL（http://127.0.0.1:…/oauth/callback/…）",
            ),
            moves: vec![],
            move_pick: Default::default(),
            move_to: Target::Both,
            move_note: None,
        }
    }

    /// 選んでいるアカウントを合わせて読み直す（設定ウィンドウの定期の読み直しから。この欄を出しているときだけ）。
    pub fn set_account(&mut self, a: &Account, tx: Option<Sender<Cmd>>, cx: &mut Context<Self>) {
        if self.account.as_ref().map(|x| &x.id) != Some(&a.id) {
            self.open_detail = None;
            self.rejecting = None;
            self.confirm_remove = None;
            self.note = None;
            self.gw_read = None;
            *self.consent_url.lock().unwrap() = None;
            self.move_pick.clear();
            self.move_note = None;
        }
        self.paths = Some(Paths::for_account(&a.id));
        self.level = level_of(a);
        self.account = Some(a.clone());
        self.tx = tx;
        let popped = self.bg.lock().unwrap().pop();
        if let Some((ok, text)) = popped {
            let n = match text.strip_prefix("MOVED\n") {
                Some(t) => {
                    self.move_note = Some(t.to_string());
                    (ok, "ccc2 の管理に移しました（下の「/plugin で追加した plugin を ccc2 の管理に移す」に案内があります）".to_string())
                }
                None => (ok, text),
            };
            self.note = Some(n);
            // 裏の操作が済んだら状態をすぐ読み直す
            self.gw_read = None;
        }
        self.reload();
        if self.gw_read.is_none_or(|t| t.elapsed() >= GW_EVERY) {
            self.reload_gw();
        }
        cx.notify();
    }

    /// gateway の状態（`gw/status.json`。小さいので重くない）と、移す候補（/plugin で入れたもの）を読む。
    fn reload_gw(&mut self) {
        self.gw = self.paths.as_ref().and_then(crate::gateway::status);
        self.gw_replaced = self.paths.as_ref().and_then(crate::gateway::Replaced::read);
        self.gw_current = crate::gateway::current_build();
        self.gw_read = Some(Instant::now());
        if let Some(p) = &self.paths
            && let Some(root) = root_of(&p.dir)
        {
            self.moves = mg::candidates(&root, &p.dir, self.level);
            let cat = Catalog::load(&root).unwrap_or_default();
            self.cands = source::visible_candidates(&root, &p.dir, &cat, self.level);
            let keys: Vec<String> = self.moves.iter().map(|c| c.key.clone()).collect();
            self.move_pick.retain(|k| keys.contains(k));
        }
    }

    /// このアカウントの Task Board を開く。開けなければ理由（バージョンの違いなど）を返す。
    fn board(&self) -> Result<Board, String> {
        let paths = self.paths.as_ref().ok_or("アカウントを選んでいません")?;
        open_board(&paths.board_db())
    }

    fn reload(&mut self) {
        let Some(paths) = self.paths.clone() else {
            return;
        };
        match load_requests(&paths.board_db()) {
            Ok(l) => {
                self.requests = l.active;
                self.restart = l.restart;
                self.recent = l.recent;
                self.load_error = None;
            }
            Err(e) => {
                // 前に読めた分は残さない（古い一覧で承認させないため）。理由を画面に出す
                self.requests.clear();
                self.restart.clear();
                self.recent.clear();
                self.load_error = Some(e);
            }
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
        let store: Vec<String> = source::marketplaces_in(&ccc2_board::plugins::store_dir(&root))
            .into_iter()
            .map(|(m, _)| m)
            .collect();
        let used: Vec<String> = self.rows.iter().map(|r| r.u.id.clone()).collect();
        self.tree = plugin_tree::build(&store, &cat, &used, &self.requests, self.level);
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
        let b = match self.board() {
            Ok(b) => b,
            Err(e) => return self.err(e),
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
        match self.board().and_then(|b| {
            b.reject_plugin_request(id, &reason, crate::launch::MAIN)
                .map_err(|e| e.to_string())
        }) {
            Ok(r) => self.ok(format!(
                "{} を拒否しました（Main session に伝えます）",
                r.label()
            )),
            Err(e) => self.err(e),
        }
        self.reject_reason.update(cx, |t, cx| t.clear(cx));
        self.rejecting = None;
        self.reload();
        cx.notify();
    }

    /// 起動し直しの答え（D9）。
    fn answer_restart(&mut self, id: i64, now: bool, cx: &mut Context<Self>) {
        if let Err(e) = self
            .board()
            .and_then(|b| b.answer_plugin_restart(id, now).map_err(|e| e.to_string()))
        {
            self.err(e);
            self.reload();
            cx.notify();
            return;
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
                "{t}（Epic Agent には次に起動するときから、Main session には起動し直すと効きます）"
            )),
            Err(e) => self.err(e),
        }
        self.reload();
        cx.notify();
    }

    /// 「入れる」: 確認（依頼）を作る。承認は同じ欄で行う。
    fn add_key(&mut self, key: String, cx: &mut Context<Self>) {
        let key = key.trim().to_string();
        if key.is_empty() {
            return;
        }
        let Some(paths) = self.paths.clone() else {
            return;
        };
        let b = match self.board() {
            Ok(b) => b,
            Err(e) => return self.err(e),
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
                reason: "人間が画面で追加".into(),
                source: c.from.as_str().into(),
                detail: source::install_detail(
                    &paths.dir,
                    &cat,
                    self.level,
                    &c,
                    Target::Both,
                    "人間が画面で追加",
                ),
            })
            .map_err(|e| e.to_string())
        })();
        match res {
            Ok(r) => {
                self.ok(format!(
                    "{} の追加の確認を出しました。中身を見て承認してください",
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

    /// 「更新を確かめる」: 登録一覧より新しいバージョンが手元にあれば更新の確認（依頼）を作る。無ければ理由を出す。
    /// ネットワークは使わない（git の marketplace の取り直しは「marketplace を追加」から）。
    fn check_update(&mut self, key: String, cx: &mut Context<Self>) {
        let Some(paths) = self.paths.clone() else {
            return;
        };
        let Some(root) = root_of(&paths.dir) else {
            return;
        };
        let b = match self.board() {
            Ok(b) => b,
            Err(e) => return self.err(e),
        };
        match update::prepare(
            &root,
            &paths.dir,
            self.level,
            &key,
            "人間が画面で更新を確かめた",
        ) {
            Ok(update::Prepared::Request(n)) => match b.add_plugin_request(&n) {
                Ok(r) => {
                    self.ok(format!(
                        "{}（{}）の確認を出しました。上の【要対応】で差分を見て承認してください",
                        r.label(),
                        r.title()
                    ));
                    self.open_detail = Some(r.label());
                }
                Err(e) => self.err(e.to_string()),
            },
            Ok(update::Prepared::None(why)) => self.ok(why),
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
        self.ok(format!("marketplace「{src}」を追加しています…"));
        self.mkt_source.update(cx, |t, cx| t.clear(cx));
        std::thread::spawn(move || {
            let _ = ccc2_perm::create_dir_all(ccc2_board::plugins::store_dir(&root));
            let out = crate::plugins::store_marketplace_add_command(&root, &src).output();
            // claude が umask のまま書いたものを閉じる
            ccc2_perm::restrict_tree(&ccc2_board::plugins::store_dir(&root));
            bg.lock().unwrap().push(match out {
                Ok(o) if o.status.success() => {
                    (true, format!("marketplace「{src}」を追加しました"))
                }
                Ok(o) => (
                    false,
                    format!(
                        "marketplace「{src}」を追加できません: {}",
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

    /// 「gateway を使う」の入り切り: config.json に書き、束を作り直し、gateway を起動・停止する。
    fn toggle_gateway(&mut self, cx: &mut Context<Self>) {
        let (Some(a), Some(paths)) = (self.account.clone(), self.paths.clone()) else {
            return;
        };
        let on = !a.mcp_gateway;
        let a = match Config::update_account(&a.id, |x| x.mcp_gateway = on) {
            Ok(a) => a,
            Err(e) => return self.err(format!("設定を保存できません: {e}")),
        };
        if let Some(tx) = &self.tx {
            let _ = tx.send(Cmd::AccountUpdated(Box::new(a.clone())));
        }
        self.account = Some(a.clone());
        // 束（写しの .mcp.json）を gateway 向け・元の形に作り直す
        if let Some(root) = root_of(&paths.dir)
            && let Err(e) = bundle::rebuild(
                &root,
                &paths.dir,
                self.level,
                crate::gateway::enabled_id(&a),
            )
        {
            self.err(format!("プラグイン構成を再生成できません: {e}"));
        } else {
            self.ok(if on {
                "gateway を使うようにしました。起動しています…（Main session・Epic Agent は起動し直すと効きます）"
            } else {
                "gateway を切りました（claude が直接つなぐ形に戻します。Main session・Epic Agent は起動し直すと効きます）"
            });
        }
        let bg = self.bg.clone();
        std::thread::spawn(move || {
            let r = if on {
                crate::gateway::ensure_running(&paths, &a).map(|_| "gateway を起動しました")
            } else if crate::gateway::status(&paths).is_none() {
                return;
            } else {
                crate::gateway::stop(&paths).map(|_| "gateway を止めました")
            };
            bg.lock().unwrap().push(match r {
                Ok(t) => (true, t.to_string()),
                Err(e) if on => (false, format!("gateway を起動できません: {e}")),
                Err(e) => (false, format!("gateway を止められません: {e}")),
            });
        });
        self.gw_read = None;
        cx.notify();
    }

    /// 「起動する」: gateway を起動する（裏のスレッド）。
    fn start_gateway(&mut self, cx: &mut Context<Self>) {
        let (Some(a), Some(paths)) = (self.account.clone(), self.paths.clone()) else {
            return;
        };
        self.ok("gateway を起動しています…");
        let bg = self.bg.clone();
        std::thread::spawn(move || {
            bg.lock()
                .unwrap()
                .push(match crate::gateway::ensure_running(&paths, &a) {
                    Ok(_) => (true, "gateway を起動しました".into()),
                    Err(e) => (false, format!("gateway を起動できません: {e}")),
                });
        });
        cx.notify();
    }

    /// サーバー 1 つの操作（裏のスレッド）。`consent` は返った認可の URL を既定のブラウザで開く。
    fn gw_op(&mut self, op: GwOp, server: String, cx: &mut Context<Self>) {
        let Some(paths) = self.paths.clone() else {
            return;
        };
        self.ok(format!("{server}: {}", op.doing()));
        let bg = self.bg.clone();
        let consent_url = self.consent_url.clone();
        std::thread::spawn(move || {
            let req = match op {
                GwOp::Reconnect => serde_json::json!({"op": "reconnect", "server": server}),
                GwOp::Consent | GwOp::Forget => serde_json::json!({
                    "op": "consent",
                    "server": server,
                    "forget": op == GwOp::Forget,
                }),
            };
            let note = match crate::gateway::call(&paths, req, Duration::from_secs(30)) {
                Err(e) => (false, format!("{server}: {}: {e}", op.cannot())),
                Ok(v) if op == GwOp::Reconnect => (
                    true,
                    format!(
                        "{server}: {}",
                        v["text"].as_str().unwrap_or("つなぎ直しました")
                    ),
                ),
                Ok(v) => {
                    let url = v["url"].as_str().unwrap_or("").to_string();
                    if !(url.starts_with("https://") || url.starts_with("http://")) {
                        (false, format!("{server}: 認可の URL を受け取れません"))
                    } else {
                        *consent_url.lock().unwrap() = Some(url.clone());
                        match std::process::Command::new("open").arg(&url).spawn() {
                            Ok(_) => (
                                true,
                                format!(
                                    "{server}: ブラウザで同意の画面を開きました。済むと自動で使えるようになります"
                                ),
                            ),
                            Err(e) => (
                                false,
                                format!(
                                    "{server}: ブラウザを開けません（{e}）。下の URL を開き、戻った先の URL を下の欄に貼り付けて「送信」を押してください"
                                ),
                            ),
                        }
                    }
                }
            };
            bg.lock().unwrap().push(note);
        });
        cx.notify();
    }

    /// ブラウザが開けないときの貼り戻し（戻り先の URL を gateway に渡す）。
    fn finish_consent(&mut self, cx: &mut Context<Self>) {
        let url = self.finish_url.read(cx).text().trim().to_string();
        let Some(paths) = self.paths.clone() else {
            return;
        };
        if url.is_empty() {
            return;
        }
        self.finish_url.update(cx, |t, cx| t.clear(cx));
        self.ok("同意の結果を gateway に渡しています…");
        let bg = self.bg.clone();
        let consent_url = self.consent_url.clone();
        std::thread::spawn(move || {
            let r = crate::gateway::call(
                &paths,
                serde_json::json!({"op": "finish", "url": url}),
                Duration::from_secs(30),
            );
            bg.lock().unwrap().push(match r {
                Ok(v) => {
                    *consent_url.lock().unwrap() = None;
                    (
                        true,
                        format!(
                            "{}: 同意が済みました",
                            v["server"].as_str().unwrap_or("サーバー")
                        ),
                    )
                }
                Err(e) => (false, format!("同意を終えられません: {e}")),
            });
        });
        cx.notify();
    }

    /// 選んだ plugin を ccc2 の管理に移す（裏のスレッド。本体を写す・束を作り直す）。
    fn migrate(&mut self, cx: &mut Context<Self>) {
        let (Some(a), Some(paths)) = (self.account.clone(), self.paths.clone()) else {
            return;
        };
        let keys: Vec<String> = self.move_pick.iter().cloned().collect();
        if keys.is_empty() {
            return self.err("移す plugin を選んでください");
        }
        let to = self.move_to;
        let level = self.level;
        self.ok(format!("{} を ccc2 の管理に移しています…", keys.join("・")));
        self.move_pick.clear();
        let bg = self.bg.clone();
        std::thread::spawn(move || {
            let acc = crate::plugins::Account {
                id: &a.id,
                paths: &paths,
                level,
                gateway: a.mcp_gateway,
            };
            let r = crate::plugins::migrate(&acc, &keys, to);
            // gateway に移した plugin のサーバーを読み直させる（動いていなければ何もしない）
            if r.is_ok() && a.mcp_gateway {
                crate::gateway::reload(&paths);
            }
            // 移した後の案内は長いので、欄の下に全文を出す（知らせには一言）
            bg.lock().unwrap().push(match r {
                Ok(t) => (true, format!("MOVED\n{t}")),
                Err(e) => (false, format!("移せません: {e}")),
            });
        });
        self.gw_read = None;
        cx.notify();
    }

    /// stdio のサーバーの「共有」の入り切り（config.json の mcp_shared。gateway に読み直させる）。
    fn toggle_shared(&mut self, server: String, cx: &mut Context<Self>) {
        let (Some(a), Some(paths)) = (self.account.clone(), self.paths.clone()) else {
            return;
        };
        let on = !a.mcp_shared.contains(&server);
        let s2 = server.clone();
        let a = match Config::update_account(&a.id, |x| {
            x.mcp_shared.retain(|k| *k != s2);
            if on {
                x.mcp_shared.push(s2.clone());
            }
        }) {
            Ok(a) => a,
            Err(e) => return self.err(format!("設定を保存できません: {e}")),
        };
        if let Some(tx) = &self.tx {
            let _ = tx.send(Cmd::AccountUpdated(Box::new(a.clone())));
        }
        self.account = Some(a);
        self.ok(if on {
            format!("{server}: セッションの間で 1 つのプロセスを共有します（状態を持たないサーバーだけにしてください。動いているセッションは次の呼び出しから）")
        } else {
            format!("{server}: セッションごとに 1 つのプロセスを起動します")
        });
        std::thread::spawn(move || crate::gateway::reload(&paths));
        self.gw_read = None;
        cx.notify();
    }

    /// 同意の知らせの入り切り（config.json の mcp_quiet。gateway に読み直させる）。
    /// `target` は `<plugin>/<サーバー>` か plugin のすべて（`<plugin>/*`）。`siblings` は同じ plugin のサーバー
    /// （plugin のすべてを止めている中で 1 つだけ入れるとき、ほかを 1 つずつ止めたままにする）。
    fn toggle_quiet(&mut self, target: String, siblings: Vec<String>, cx: &mut Context<Self>) {
        let (Some(a), Some(paths)) = (self.account.clone(), self.paths.clone()) else {
            return;
        };
        let Some((plugin, server)) = target.split_once('/') else {
            return;
        };
        let whole = server == "*";
        let quiet_now = a.mcp_quiet_state(&target);
        let a = match Config::update_account(&a.id, |x| x.toggle_mcp_quiet(&target, &siblings)) {
            Ok(a) => a,
            Err(e) => return self.err(format!("設定を保存できません: {e}")),
        };
        if let Some(tx) = &self.tx {
            let _ = tx.send(Cmd::AccountUpdated(Box::new(a.clone())));
        }
        self.account = Some(a);
        let name = if whole {
            format!("{plugin} のすべてのサーバー")
        } else {
            target.clone()
        };
        self.ok(if quiet_now {
            format!("{name}: 同意が要るときは Main session・通知に知らせます")
        } else {
            format!("{name}: 同意が要っても知らせません（状態はこの欄に出ます。Main session にも聞けます）")
        });
        std::thread::spawn(move || crate::gateway::reload(&paths));
        self.gw_read = None;
        cx.notify();
    }

    /// claude.ai のコネクタの入り切り（config.json。Main session・Epic Agent は起動し直すと効く）。
    fn toggle_connectors(&mut self, cx: &mut Context<Self>) {
        let Some(a) = self.account.clone() else {
            return;
        };
        let on = !a.claude_ai_connectors;
        let a = match Config::update_account(&a.id, |x| x.claude_ai_connectors = on) {
            Ok(a) => a,
            Err(e) => return self.err(format!("設定を保存できません: {e}")),
        };
        if let Some(tx) = &self.tx {
            let _ = tx.send(Cmd::AccountUpdated(Box::new(a.clone())));
        }
        self.account = Some(a);
        self.ok(if on {
            "claude.ai のコネクタを読み込みます（Main session・Epic Agent は起動し直すと効きます）"
        } else {
            "claude.ai のコネクタを読み込まないようにしました（Main session・Epic Agent は起動し直すと効きます）"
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
            "mcp-toggle" => self.toggle_gateway(cx),
            "mcp-start" => self.start_gateway(cx),
            "mcp-reconnect" => self.gw_op(GwOp::Reconnect, rest.trim().to_string(), cx),
            "mcp-consent" => self.gw_op(GwOp::Consent, rest.trim().to_string(), cx),
            "mcp-forget" => self.gw_op(GwOp::Forget, rest.trim().to_string(), cx),
            "mcp-share" => self.toggle_shared(rest.trim().to_string(), cx),
            "connectors-toggle" => self.toggle_connectors(cx),
            "move-pick" => {
                let k = rest.trim().to_string();
                if !self.move_pick.remove(&k) {
                    self.move_pick.insert(k);
                }
            }
            "move" => self.migrate(cx),
            "search" => self.add_name.update(cx, |t, cx| t.set_text(rest, cx)),
            "search-down" => self.search_step(true, cx),
            "search-up" => self.search_step(false, cx),
            "search-enter" => {
                let q = self.add_name.read(cx).text();
                self.search_enter(q, cx);
            }
            "mkt" => {
                let k = rest.trim().to_string();
                let now = self
                    .tree
                    .iter()
                    .find(|g| g.name == k)
                    .is_some_and(|g| self.is_mkt_open(g));
                self.mkt_open.insert(k, !now);
            }
            "item" => {
                let k = rest.trim().to_string();
                let now = self
                    .tree
                    .iter()
                    .flat_map(|g| &g.items)
                    .find(|i| i.key == k)
                    .is_some_and(|i| self.is_item_open(i));
                self.item_open.insert(k, !now);
            }
            "recent" => self.recent_open = !self.recent_open,
            "add" => {
                self.add_key(rest.trim().to_string(), cx);
            }
            "update" => self.check_update(rest.trim().to_string(), cx),
            _ => eprintln!("ccc2: unknown plugins command: {arg}"),
        }
        cx.notify();
    }
}

/// gateway のサーバー 1 つへの操作。
#[derive(Clone, Copy, PartialEq, Eq)]
enum GwOp {
    Reconnect,
    Consent,
    Forget,
}

impl GwOp {
    fn doing(self) -> &'static str {
        match self {
            GwOp::Reconnect => "つなぎ直しています…",
            GwOp::Consent => "同意を始めています…",
            GwOp::Forget => "認証をやり直しています…",
        }
    }
    fn cannot(self) -> &'static str {
        match self {
            GwOp::Reconnect => "つなぎ直せません",
            GwOp::Consent => "同意を始められません",
            GwOp::Forget => "認証をやり直せません",
        }
    }
}

/// 台帳の plugin の中身（本体の場所・最初に追加したアカウント・skill・hooks・同梱の MCP など）。
fn entry_detail(e: &CatalogEntry) -> String {
    match inspect(&e.path) {
        Ok(c) => format!(
            "- 本体: {}\n- 最初に追加したアカウント: {}\n{}",
            e.path.display(),
            e.first_account,
            c.markdown()
        ),
        Err(err) => err,
    }
}

/// 説明の文（最初の 1 文だけを出し、続きは「?」の吹き出しへ）。
fn hint(s: &str) -> AnyElement {
    super::components::help_text(s)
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
        .children({
            // ```diff の囲みの中は、消えた行（-）を赤、増えた行（+）を緑にする
            let mut in_diff = false;
            text.lines()
                .map(|l| {
                    let fence = l.starts_with("```");
                    if fence {
                        in_diff = !in_diff && l.trim() == "```diff";
                    }
                    let d = div().child(if l.is_empty() {
                        " ".to_string()
                    } else {
                        l.to_string()
                    });
                    match (in_diff && !fence, l.chars().next()) {
                        (true, Some('-')) => d.text_color(theme::danger()),
                        (true, Some('+')) => d.text_color(theme::ok()),
                        _ => d,
                    }
                })
                .collect::<Vec<_>>()
        })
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
            .child(div().flex_1().min_w_0().child(r.title()))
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
                        "キャンセル",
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
                    "{}（{}）を済ませました。動いている Main session を起動し直しますか？（Epic Agent は次に起動するときから効きます）",
                    r.label(),
                    r.title()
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

    /// 使っている plugin の設定（出す先・同梱の MCP・レベル・中身・解除）。名前と束に入らない理由は見出しの行に出す。
    fn plugin_row(&self, i: usize, row: &Row, cx: &mut Context<Self>) -> AnyElement {
        let id = row.u.id.clone();
        let mut r = div().flex().flex_wrap().items_center().gap_2();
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
        // 読み込み方（常に読み込む → 名前だけ → 呼んだときだけ の順に替える。docs/ccc2-profile-skills-design.md 5.2）。
        // hooks・MCP・command・agent のある plugin は「呼んだときだけ」を飛ばす（効かなくなるため）
        let load = row.u.load;
        let blockers = row
            .entry
            .as_ref()
            .map(|e| ccc2_board::plugins::on_demand_blockers(&e.path))
            .unwrap_or_default();
        let a = id.clone();
        r = r.child(button(
            &format!("pl-load-{i}"),
            &format!("読み込み方: {}", load.label()),
            if load == Load::Always {
                theme::dim()
            } else {
                theme::accent()
            },
            cx.listener(move |this, _, _, cx| {
                let mut next = match load {
                    Load::Always => Load::NameOnly,
                    Load::NameOnly => Load::OnDemand,
                    Load::OnDemand => Load::Always,
                };
                let skip = next == Load::OnDemand && !blockers.is_empty();
                if skip {
                    next = Load::Always;
                }
                let note = if skip {
                    format!(
                        "（{} があるので「呼んだときだけ」にはできません）",
                        blockers.join("・")
                    )
                } else if next == Load::OnDemand {
                    "（入力欄の /skill: か「skill」ボタンで呼びます）".to_string()
                } else {
                    String::new()
                };
                let a = a.clone();
                this.change(
                    move |s, _| {
                        s.set_load(&a, next);
                        Ok(format!(
                            "{a} の読み込み方を「{}」にしました{note}",
                            next.label()
                        ))
                    },
                    cx,
                );
            }),
        ));
        if row.entry.as_ref().is_some_and(|e| !e.mcp.is_empty()) {
            let on = row.u.mcp;
            let a = id.clone();
            r = r.child(toggle(
                &format!("pl-mcp-{i}"),
                "同梱の MCP",
                on,
                cx.listener(move |this, _, _, cx| {
                    let a = a.clone();
                    this.change(
                        move |s, _| {
                            if let Some(u) = s.plugins.iter_mut().find(|u| u.id == a) {
                                u.mcp = !on;
                            }
                            Ok(format!(
                                "{a} の同梱の MCP を {} にしました",
                                if on { "OFF" } else { "ON" }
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
                            let e = c.plugins.get_mut(&a).ok_or("登録一覧にありません")?;
                            e.level = next;
                            Ok(format!(
                                "{a} のレベルを {} にしました（全アカウントに効きます。これより低いアカウントのプラグイン構成からは外れます）",
                                next.label()
                            ))
                        },
                        cx,
                    );
                }),
            ));
            let k = id.clone();
            r = r.child(button(
                &format!("pl-update-{i}"),
                "更新を確かめる",
                theme::dim(),
                cx.listener(move |this, _, _, cx| this.check_update(k.clone(), cx)),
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
                        .child("このアカウントでの使用を解除しますか？"),
                )
                .child(button(
                    &format!("pl-rm-yes-{i}"),
                    "解除",
                    theme::danger(),
                    cx.listener(move |this, _, _, cx| {
                        this.confirm_remove = None;
                        let a = a.clone();
                        this.change(
                            move |s, _| {
                                s.remove(&a);
                                Ok(format!("{a} の使用を解除しました"))
                            },
                            cx,
                        );
                    }),
                ))
                .child(button(
                    &format!("pl-rm-no-{i}"),
                    "キャンセル",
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
                "解除",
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
            col = col.child(detail_box(&entry_detail(e)));
        }
        col.into_any_element()
    }
}

impl PluginsEditor {
    /// 「MCP（gateway）」の小見出しの中身。
    fn gateway_section(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let on = self.account.as_ref().is_some_and(|a| a.mcp_gateway);
        let mut out = vec![
            div()
                .mt_2()
                .font_weight(FontWeight::SEMIBOLD)
                .child("MCP（gateway）")
                .into_any_element(),
            hint(
                "使うと、plugin の同梱と profile/mcp.json の MCP（http・sse・stdio）を ccc2 の gateway 経由でつなぎます（トークンは ccc2 が Keychain に持ち、stdio は gateway が子のプロセスとして起動します）。Main session・Epic Agent は起動し直すと効きます。OFF にすると元の形（claude が直接つなぐ）に戻ります",
            ),
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(toggle(
                    "pl-gw-toggle",
                    "gateway を使う",
                    on,
                    cx.listener(|this, _, _, cx| this.toggle_gateway(cx)),
                ))
                .into_any_element(),
        ];
        match &self.gw {
            None if on => out.push(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::danger())
                            .child("gateway が動いていません"),
                    )
                    .child(button(
                        "pl-gw-start",
                        "起動する",
                        theme::accent(),
                        cx.listener(|this, _, _, cx| this.start_gateway(cx)),
                    ))
                    .into_any_element(),
            ),
            None => {}
            Some(st) => {
                if !on {
                    out.push(hint("（gateway はまだ動いています。少し後に止まります）"));
                }
                // ビルドと入れ替え（アプリを作り直した後に古い gateway が動き続けていないか）
                for (tone, text) in crate::gateway::build_notes(
                    st,
                    self.gw_current.as_ref(),
                    self.gw_replaced.as_ref(),
                    ccc2_board::now_ms(),
                ) {
                    let color = match tone {
                        crate::gateway::Tone::Dim => theme::dim(),
                        crate::gateway::Tone::Warn => theme::warn(),
                        crate::gateway::Tone::Danger => theme::danger(),
                    };
                    out.push(
                        div()
                            .text_xs()
                            .text_color(color)
                            .child(text)
                            .into_any_element(),
                    );
                }
                if st.servers.is_empty() {
                    out.push(hint("（中継するサーバーはありません）"));
                } else {
                    out.push(hint(
                        "サーバーごとの状態・同意・共有・同意の知らせは、上の marketplace の中のその plugin を開くと出ます（plugin に属さないものは「plugin に属さない MCP」）。",
                    ));
                }
                if st.servers.iter().any(|s| s.auth.needs_human() || s.quiet) {
                    out.push(hint(
                    "同意しないままにしておくサーバーは「同意の知らせ」を OFF にすると、同意待ちでも Main session・通知に知らせません（状態はこの欄に出ます。使うときは「ブラウザで同意する」を押してください）",
                ));
                }
                if st.servers.iter().any(|s| s.kind == "stdio") {
                    out.push(hint(
                        "stdio: 既定はエージェントのセッションごとに 1 つのプロセスを起動します（状態が混ざらないように）。状態を持たない軽いものだけ「共有」を ON にすると 1 つのプロセスを使い回します",
                    ));
                }
            }
        }
        out
    }

    /// 「claude.ai のコネクタ」の小見出しの中身（F68 の D7）。
    fn connectors_section(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let on = self.account.as_ref().is_none_or(|a| a.claude_ai_connectors);
        vec![
            div()
                .mt_2()
                .font_weight(FontWeight::SEMIBOLD)
                .child("claude.ai のコネクタ")
                .into_any_element(),
            hint(
                "claude.ai で接続したコネクタ（claude.ai のログインに付く MCP）を、このアカウントの Main session・Epic Agent に読み込むかを選びます（既定は ON）。OFF にすると読み込みません（トークンを ccc2 だけが持つ方針を徹底するときに使います。起動し直すと効きます）。",
            ),
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(toggle(
                    "pl-connectors-toggle",
                    "読み込む",
                    on,
                    cx.listener(|this, _, _, cx| this.toggle_connectors(cx)),
                ))
                .into_any_element(),
        ]
    }

    /// 「/plugin で追加した plugin を ccc2 の管理に移す」の小見出しの中身（候補が無く、結果も無ければ出さない）。
    fn migrate_section(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if self.moves.is_empty() && self.move_note.is_none() {
            return vec![];
        }
        let gw_on = self.account.as_ref().is_some_and(|a| a.mcp_gateway);
        let mut out = vec![
            div()
                .mt_2()
                .font_weight(FontWeight::SEMIBOLD)
                .child("/plugin で追加した plugin を ccc2 の管理に移す")
                .into_any_element(),
            hint(
                "claude の /plugin で追加して有効になっている plugin です。移すと ccc2 の登録一覧に載せてこのアカウントで有効にし、レベルでの出し分けと gateway が効くようになります（本体はこのアカウントの claude からコピーし、ネットワークは使いません。二重に読ませないよう、claude の設定の有効な plugin からは削除します）。",
            ),
            hint(if gw_on {
                "注意: claude が持っていた MCP のトークンは移せません（ccc2 は読みません）。移した後、http・sse の MCP は下の「MCP（gateway）」で同意し直しが要ります"
            } else {
                "注意: 同梱の MCP は、gateway を使わない間は今までどおり claude が直接つなぎます。gateway を使うようにすると、claude が持っていたトークンは移せないので同意し直しが要ります"
            }),
        ];
        for (i, c) in self.moves.iter().enumerate() {
            let picked = self.move_pick.contains(&c.key);
            let mut kinds: std::collections::BTreeMap<&str, usize> = Default::default();
            for m in &c.mcp {
                *kinds.entry(m.kind.as_str()).or_default() += 1;
            }
            let consent = c.needs_consent().len();
            let mcp = if kinds.is_empty() {
                "MCP なし".to_string()
            } else {
                format!(
                    "MCP: {}{}",
                    kinds
                        .iter()
                        .map(|(k, n)| format!("{k} {n}"))
                        .collect::<Vec<_>>()
                        .join("・"),
                    if consent > 0 && gw_on {
                        format!("（同意し直し {consent}）")
                    } else {
                        String::new()
                    }
                )
            };
            let key = c.key.clone();
            let mut row = div().flex().items_center().gap_2();
            if c.blocked.is_none() {
                row = row.child(button(
                    &format!("pl-move-pick-{i}"),
                    if picked { "[✓]" } else { "[  ]" },
                    if picked {
                        theme::accent()
                    } else {
                        theme::dim()
                    },
                    cx.listener(move |this, _, _, cx| {
                        if !this.move_pick.remove(&key) {
                            this.move_pick.insert(key.clone());
                        }
                        cx.notify();
                    }),
                ));
            }
            row = row
                .child(
                    div()
                        .min_w_0()
                        .font_family(theme::mono())
                        .child(c.key.clone()),
                )
                .child(
                    div()
                        .min_w_0()
                        .text_xs()
                        .text_color(theme::dim())
                        .child(format!("{}  {mcp}", c.version)),
                );
            if c.selected {
                row = row.child(
                    div()
                        .text_xs()
                        .text_color(theme::dim())
                        .child("（ccc2 の有効リストにもあります）"),
                );
            }
            let mut col = div()
                .flex()
                .flex_col()
                .gap_1()
                .px_2()
                .py_1()
                .rounded_md()
                .bg(theme::card())
                .child(row);
            if let Some(b) = &c.blocked {
                col = col.child(div().text_xs().text_color(theme::danger()).child(b.clone()));
            }
            out.push(col.into_any_element());
        }
        if !self.moves.is_empty() {
            let to = self.move_to;
            out.push(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().text_xs().child("移した後の出す先:"))
                    .child(button(
                        "pl-move-to",
                        to.label(),
                        theme::dim(),
                        cx.listener(move |this, _, _, cx| {
                            this.move_to = match to {
                                Target::Both => Target::Main,
                                Target::Main => Target::Worker,
                                Target::Worker => Target::Both,
                            };
                            cx.notify();
                        }),
                    ))
                    .child(button(
                        "pl-move",
                        &format!("選んだものを移す（{}）", self.move_pick.len()),
                        if self.move_pick.is_empty() {
                            theme::dim()
                        } else {
                            theme::accent()
                        },
                        cx.listener(|this, _, _, cx| this.migrate(cx)),
                    ))
                    .into_any_element(),
            );
        }
        if let Some(n) = &self.move_note {
            out.push(hint("移した結果と、この後にすること:"));
            out.push(detail_box(n));
        }
        out
    }

    /// gateway のサーバー 1 行（名前・先・状態・道具の数・操作）。
    fn gw_row(
        &self,
        i: usize,
        s: &ServerStatus,
        quiet: bool,
        siblings: Vec<String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use ccc2_gateway::Conn;
        let label = s.key().label();
        let color = match (&s.conn, &s.auth) {
            (Conn::Unreachable { .. } | Conn::Unusable { .. }, _) => theme::danger(),
            (_, Auth::RefreshFailed { .. }) => theme::danger(),
            (_, a) if a.needs_human() => theme::warn(),
            (Conn::Connected { .. }, _) => theme::ok(),
            _ => theme::dim(),
        };
        // 1 行目: 名前・先・道具の数・操作。2 行目: 一言の状態
        let mut r = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .min_w_0()
                    .font_family(theme::mono())
                    .child(label.clone()),
            )
            .when(!s.kind.is_empty(), |d| d.child(chip(&s.kind, theme::dim())))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(theme::dim())
                    .child(s.host.clone()),
            )
            .when_some(s.tools, |d, n| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme::dim())
                        .child(format!("ツール {n}")),
                )
            })
            .when_some(s.processes, |d, n| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme::dim())
                        .child(format!("プロセス {n}")),
                )
            });
        if s.kind == "stdio" {
            let l = label.clone();
            r = r.child(toggle(
                &format!("pl-gw-share-{i}"),
                "共有",
                s.shared,
                cx.listener(move |this, _, _, cx| this.toggle_shared(l.clone(), cx)),
            ));
        }
        let l = label.clone();
        r = r.child(toggle(
            &format!("pl-gw-quiet-{i}"),
            "同意の知らせ",
            !quiet,
            cx.listener(move |this, _, _, cx| this.toggle_quiet(l.clone(), siblings.clone(), cx)),
        ));
        let l = label.clone();
        r = r.child(button(
            &format!("pl-gw-reconnect-{i}"),
            "つなぎ直す",
            theme::dim(),
            cx.listener(move |this, _, _, cx| this.gw_op(GwOp::Reconnect, l.clone(), cx)),
        ));
        let op = match s.auth {
            Auth::NeedsConsent { .. } | Auth::Pending { .. } | Auth::RefreshFailed { .. } => {
                Some((GwOp::Consent, "ブラウザで同意する", theme::accent()))
            }
            Auth::Ok { .. } => Some((GwOp::Forget, "認証をやり直す", theme::dim())),
            _ => None,
        };
        if let Some((op, text, c)) = op {
            let l = label;
            r = r.child(button(
                &format!("pl-gw-consent-{i}"),
                text,
                c,
                cx.listener(move |this, _, _, cx| this.gw_op(op, l.clone(), cx)),
            ));
        }
        div()
            .flex()
            .flex_col()
            .gap_1()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(theme::card())
            .child(r)
            .child(div().text_xs().text_color(color).child(s.summary()))
            .into_any_element()
    }
}

/// 開閉の印。
fn caret(open: bool) -> &'static str {
    if open { "▾" } else { "▸" }
}

impl PluginsEditor {
    /// 「名前で探して追加」で Enter: 選んでいる候補の確認を出す（候補が無ければ打った文字のまま）。
    fn search_enter(&mut self, query: String, cx: &mut Context<Self>) {
        let hits = plugin_search::filter(&self.cands, &query);
        let key = if query.trim().is_empty() {
            return;
        } else {
            match hits.get(self.pick.min(hits.len().saturating_sub(1))) {
                Some(&i) => self.cands[i].key(),
                None => query,
            }
        };
        self.pick = 0;
        self.add_key(key, cx);
    }

    fn search_step(&mut self, down: bool, cx: &mut Context<Self>) {
        let q = self.add_name.read(cx).text();
        let n = plugin_search::filter(&self.cands, &q)
            .len()
            .min(SEARCH_SHOWN);
        self.pick = plugin_search::step(self.pick, n, down);
        cx.notify();
    }

    /// marketplace を開いているか（押して変えていなければ、使っているか申請中の plugin を含むときに開く）。
    fn is_mkt_open(&self, g: &Group) -> bool {
        self.mkt_open
            .get(&g.name)
            .copied()
            .unwrap_or_else(|| g.open_by_default())
    }

    /// plugin の設定を開いているか（既定は、申請中か同意待ちの MCP があるときだけ開く）。
    fn is_item_open(&self, it: &Item) -> bool {
        self.item_open.get(&it.key).copied().unwrap_or_else(|| {
            it.request.is_some()
                || self
                    .servers_of(&it.name)
                    .iter()
                    .any(|(_, s)| s.auth.needs_human() && !s.quiet)
        })
    }

    /// その plugin の gateway のサーバー（`gw/status.json` の並びの添え字つき）。
    fn servers_of(&self, plugin: &str) -> Vec<(usize, &ServerStatus)> {
        self.gw
            .as_ref()
            .map(|st| {
                st.servers
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s.plugin == plugin)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// サーバーの行（同じ plugin のサーバーが 2 つ以上なら、先頭に plugin のすべての「同意の知らせ」の入り切り）。
    fn server_rows(
        &self,
        list: &[(usize, &ServerStatus)],
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let account = self.account.clone();
        let mut out = vec![];
        let mut last_plugin: Option<&str> = None;
        for (i, s) in list {
            let siblings: Vec<String> = list
                .iter()
                .filter(|(_, x)| x.plugin == s.plugin)
                .map(|(_, x)| x.key().label())
                .collect();
            if last_plugin != Some(s.plugin.as_str()) && siblings.len() > 1 {
                let all = format!("{}/*", s.plugin);
                let quiet_all = account.as_ref().is_some_and(|a| a.mcp_quiet.contains(&all));
                let sib = siblings.clone();
                out.push(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().text_xs().text_color(theme::dim()).child(format!(
                            "{} のすべて（{}）",
                            s.plugin,
                            siblings.len()
                        )))
                        .child(toggle(
                            &format!("pl-gw-quiet-all-{i}"),
                            "同意の知らせ",
                            !quiet_all,
                            cx.listener(move |this, _, _, cx| {
                                this.toggle_quiet(all.clone(), sib.clone(), cx)
                            }),
                        ))
                        .into_any_element(),
                );
            }
            last_plugin = Some(s.plugin.as_str());
            let quiet = account
                .as_ref()
                .is_some_and(|a| a.mcp_quiet_for(&s.plugin, &s.server));
            out.push(self.gw_row(*i, s, quiet, siblings, cx));
        }
        out
    }

    /// 【要対応】の帯の中身（申請・起動し直しの確認・同意待ちの MCP・同意の URL の貼り戻し・読めないときの理由）。
    fn attention(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = vec![];
        if let Some(e) = &self.load_error {
            out.push(
                div()
                    .text_xs()
                    .text_color(theme::danger())
                    .child(format!("依頼を読めません: {e}"))
                    .into_any_element(),
            );
        }
        if !self.requests.is_empty() {
            out.push(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("確認待ち・作業中（{}）", self.requests.len()))
                    .into_any_element(),
            );
        }
        for r in self.requests.clone() {
            out.push(self.request_card(&r, cx));
        }
        for r in self.restart.clone() {
            out.push(self.restart_card(&r, cx));
        }
        if let Some(st) = &self.gw {
            for (i, s) in st.servers.iter().enumerate() {
                if !(s.auth.needs_human() && !s.quiet) {
                    continue;
                }
                let l = s.key().label();
                out.push(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .p_2()
                        .rounded_md()
                        .bg(theme::warn_bg())
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(format!("MCP {l} が同意を待っています")),
                        )
                        .child(button(
                            &format!("pl-att-consent-{i}"),
                            "ブラウザで同意する",
                            theme::accent(),
                            cx.listener(move |this, _, _, cx| {
                                this.gw_op(GwOp::Consent, l.clone(), cx)
                            }),
                        ))
                        .into_any_element(),
                );
            }
        }
        if let Some(url) = self.consent_url.lock().unwrap().clone() {
            out.push(hint(
                "ブラウザが開かないときは、次の URL を開いて同意し、戻った先の URL（つながらない画面になっても、アドレスの欄の URL）を下の欄に貼り付けて「送信」を押してください。",
            ));
            out.push(detail_box(&url));
            out.push(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(360.)).child(self.finish_url.clone()))
                    .child(button(
                        "pl-gw-finish",
                        "送信",
                        theme::accent(),
                        cx.listener(|this, _, _, cx| this.finish_consent(cx)),
                    ))
                    .into_any_element(),
            );
        }
        out
    }

    /// marketplace > plugin の並び。
    fn tree_section(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = vec![
            div()
                .mt_2()
                .font_weight(FontWeight::SEMIBOLD)
                .child(format!("marketplace（{}）", self.tree.len()))
                .into_any_element(),
            hint(
                "追加済みの marketplace と、その中で使っている plugin（●）・申請中のもの（◐）・登録一覧にあるが使っていないもの（○）です。plugin の行を押すと、その plugin の設定（出す先・同梱の MCP・レベル・MCP の状態など）が開きます。",
            ),
        ];
        if self.tree.is_empty() {
            out.push(hint("（なし）"));
        }
        for (gi, g) in self.tree.iter().enumerate() {
            let open = self.is_mkt_open(g);
            let others = g.items.len()
                - g.items
                    .iter()
                    .filter(|i| i.used.is_some() || i.request.is_some())
                    .count();
            let name = g.name.clone();
            let mut head = div()
                .id(("pl-mkt", gi))
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .rounded_md()
                .bg(theme::card())
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    let now = this
                        .tree
                        .iter()
                        .find(|g| g.name == name)
                        .is_some_and(|g| this.is_mkt_open(g));
                    this.mkt_open.insert(name.clone(), !now);
                    cx.notify();
                }))
                .child(div().w(px(12.)).child(caret(open)))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .font_family(theme::mono())
                        .child(g.name.clone()),
                );
            head = head.child(if g.in_store {
                chip("store に追加済み", theme::dim())
            } else {
                chip("store にない", theme::dim())
            });
            head = head.child(
                div()
                    .flex_1()
                    .text_xs()
                    .text_color(theme::dim())
                    .child(format!("使用中 {}・ほか {}", g.used(), others)),
            );
            if g.requested() > 0 {
                head = head.child(chip(&format!("確認待ち {}", g.requested()), theme::warn()));
            }
            out.push(head.into_any_element());
            if !open {
                continue;
            }
            let mut body = div().flex().flex_col().gap_1().pl_4();
            if g.items.is_empty() {
                body = body.child(hint("（使っている・登録している plugin はありません。下の「名前で探して追加」から追加できます）"));
            }
            for it in &g.items {
                body = body.child(self.item_view(it, cx));
            }
            out.push(body.into_any_element());
        }
        out
    }

    /// plugin 1 つ（見出しの行と、開いたときの設定）。
    fn item_view(&self, it: &Item, cx: &mut Context<Self>) -> AnyElement {
        let open = self.is_item_open(it);
        let row = it.used.and_then(|i| self.rows.get(i).map(|r| (i, r)));
        let servers = self.servers_of(&it.name);
        let key = it.key.clone();
        let mark = match (&row, &it.request) {
            (Some(_), _) => "●",
            (None, Some(_)) => "◐",
            (None, None) => "○",
        };
        let mut head = div()
            .id(gpui::SharedString::from(format!("pl-item-{}", it.key)))
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(theme::card())
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                let now = this
                    .tree
                    .iter()
                    .flat_map(|g| &g.items)
                    .find(|i| i.key == key)
                    .is_some_and(|i| this.is_item_open(i));
                this.item_open.insert(key.clone(), !now);
                cx.notify();
            }))
            .child(div().w(px(12.)).child(caret(open)))
            .child(div().child(mark))
            .child(div().font_family(theme::mono()).child(it.name.clone()));
        if !it.version.is_empty() {
            head = head.child(
                div()
                    .text_xs()
                    .text_color(theme::dim())
                    .child(it.version.clone()),
            );
        }
        if let Some((_, r)) = &row {
            head = head.child(chip(&format!("出す先: {}", r.u.to.label()), theme::dim()));
            if let Some(why) = &r.reason {
                head = head.child(
                    div()
                        .text_xs()
                        .text_color(theme::danger())
                        .child(why.clone()),
                );
            }
        }
        if let Some(b) = &it.request {
            head = head.child(chip(&b.text(), theme::warn()));
        }
        if !servers.is_empty() {
            let waiting = servers.iter().filter(|(_, s)| s.auth.needs_human()).count();
            head = head.child(chip(&format!("MCP {}", servers.len()), theme::dim()));
            if waiting > 0 {
                head = head.child(chip(&format!("同意待ち {waiting}"), theme::warn()));
            }
        }
        if row.is_none() && it.request.is_none() && it.in_catalog {
            let k = it.key.clone();
            head = head.child(div().flex_1()).child(button(
                &format!("pl-item-add-{}", it.key),
                "確認して追加",
                theme::accent(),
                cx.listener(move |this, _, _, cx| this.add_key(k.clone(), cx)),
            ));
        }
        let mut col = div().flex().flex_col().gap_1().child(head);
        if !open {
            return col.into_any_element();
        }
        let mut body = div().flex().flex_col().gap_1().pl_6();
        match &row {
            Some((i, r)) => body = body.child(self.plugin_row(*i, r, cx)),
            None => {
                if let Some(b) = &it.request {
                    body = body.child(hint(&format!(
                        "{} は上の【要対応】で承認・拒否できます。",
                        b.label
                    )));
                }
                if let Some(e) = self.catalog_entry(&it.key) {
                    let k = format!("plugin:{}", it.key);
                    let shown = self.open_detail.as_deref() == Some(k.as_str());
                    body = body.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(chip(
                                &format!("レベル {}", e.level.label()),
                                theme::violet(),
                            ))
                            .child({
                                let k = it.key.clone();
                                button(
                                    &format!("pl-item-update-{}", it.key),
                                    "更新を確かめる",
                                    theme::dim(),
                                    cx.listener(move |this, _, _, cx| {
                                        this.check_update(k.clone(), cx)
                                    }),
                                )
                            })
                            .child(button(
                                &format!("pl-item-show-{}", it.key),
                                if shown {
                                    "中身を閉じる"
                                } else {
                                    "中身"
                                },
                                theme::dim(),
                                cx.listener(move |this, _, _, cx| {
                                    this.open_detail =
                                        if this.open_detail.as_deref() == Some(k.as_str()) {
                                            None
                                        } else {
                                            Some(k.clone())
                                        };
                                    cx.notify();
                                }),
                            )),
                    );
                    if shown {
                        body = body.child(detail_box(&entry_detail(&e)));
                    }
                }
            }
        }
        if !servers.is_empty() {
            body = body.child(
                div()
                    .text_xs()
                    .text_color(theme::dim())
                    .child("MCP（gateway）"),
            );
            body = body.children(self.server_rows(&servers, cx));
        }
        col = col.child(body);
        col.into_any_element()
    }

    /// 台帳の 1 件（並びを作ったときに読んだもの。無ければ読み直す）。
    fn catalog_entry(&self, key: &str) -> Option<CatalogEntry> {
        let root = root_of(&self.paths.as_ref()?.dir)?;
        Catalog::load(&root).ok()?.plugins.get(key).cloned()
    }

    /// 「plugin に属さない MCP」（profile/mcp.json の分など。並びのどの plugin にも当たらないサーバー）。
    fn orphan_servers(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(st) = &self.gw else {
            return vec![];
        };
        let names: std::collections::BTreeSet<&str> = self
            .tree
            .iter()
            .flat_map(|g| &g.items)
            .map(|i| i.name.as_str())
            .collect();
        let list: Vec<(usize, &ServerStatus)> = st
            .servers
            .iter()
            .enumerate()
            .filter(|(_, s)| !names.contains(s.plugin.as_str()))
            .collect();
        if list.is_empty() {
            return vec![];
        }
        let mut out = vec![
            div()
                .mt_2()
                .font_weight(FontWeight::SEMIBOLD)
                .child(format!("plugin に属さない MCP（{}）", list.len()))
                .into_any_element(),
            hint("profile/mcp.json のサーバーなど、上の plugin のどれにも入らないものです。"),
        ];
        out.extend(self.server_rows(&list, cx));
        out
    }

    /// 「名前で探して追加」（打つたびに絞る。↑↓ で選び ↩ で確認へ）。
    fn search_section(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let q = self.add_name.read(cx).text();
        let hits = plugin_search::filter(&self.cands, &q);
        let terms = plugin_search::terms(&q);
        let mut out = vec![
            div()
                .mt_2()
                .font_weight(FontWeight::SEMIBOLD)
                .child("名前で探して追加")
                .into_any_element(),
            hint(
                "登録一覧・このアカウントの claude に入っているもの・store の marketplace の一覧から、名前・説明・marketplace の一部で探します（打つたびに絞ります）。↑↓ で選び、↩ か「確認して追加」で確認を出します。中身を見てから承認します。",
            ),
            div()
                .flex()
                .items_center()
                .gap_2()
                .on_action(cx.listener(|this, _: &Up, _, cx| this.search_step(false, cx)))
                .on_action(cx.listener(|this, _: &Down, _, cx| this.search_step(true, cx)))
                .child(div().w(px(420.)).child(self.add_name.clone()))
                .child(button(
                    "pl-add",
                    "確認して追加",
                    theme::accent(),
                    cx.listener(|this, _, _, cx| {
                        let q = this.add_name.read(cx).text();
                        this.search_enter(q, cx)
                    }),
                ))
                .into_any_element(),
        ];
        if q.trim().is_empty() {
            return out;
        }
        if hits.is_empty() {
            out.push(hint("（一致する候補はありません。name@marketplace の形で打てば、そのまま確認を出せます）"));
            return out;
        }
        let pick = self.pick.min(hits.len().min(SEARCH_SHOWN) - 1);
        let mut list = div()
            .flex()
            .flex_col()
            .w(px(560.))
            .rounded_md()
            .border_1()
            .border_color(theme::border());
        for (n, &i) in hits.iter().take(SEARCH_SHOWN).enumerate() {
            let c = &self.cands[i];
            let key = c.key();
            let mut name = div().flex().font_family(theme::mono());
            for (t, hit) in plugin_search::spans(&c.name, &terms) {
                name = name.child(if hit {
                    div()
                        .text_color(theme::accent())
                        .font_weight(FontWeight::BOLD)
                        .child(t)
                } else {
                    div().child(t)
                });
            }
            let mut mkt = div().flex().text_xs().text_color(theme::dim()).child("@");
            for (t, hit) in plugin_search::spans(&c.marketplace, &terms) {
                mkt = mkt.child(if hit {
                    div()
                        .text_color(theme::accent())
                        .font_weight(FontWeight::BOLD)
                        .child(t)
                } else {
                    div().child(t)
                });
            }
            let k = key.clone();
            list = list.child(
                div()
                    .id(gpui::SharedString::from(format!("pl-cand-{key}")))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .cursor_pointer()
                    .when(n == pick, |d| d.bg(theme::selection()))
                    .on_click(cx.listener(move |this, _, _, cx| this.add_key(k.clone(), cx)))
                    .child(div().w(px(12.)).child(if n == pick { "›" } else { " " }))
                    .child(name)
                    .child(mkt)
                    .child(chip(c.from.label(), theme::dim()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(theme::dim())
                            .child(c.description.clone()),
                    ),
            );
        }
        out.push(list.into_any_element());
        if hits.len() > SEARCH_SHOWN {
            out.push(hint(&format!(
                "ほか {} 件（もう少し打つと絞れます）",
                hits.len() - SEARCH_SHOWN
            )));
        }
        out
    }
}

/// 「名前で探して追加」で並べる候補の数の上限
const SEARCH_SHOWN: usize = 8;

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
                "Main session に「X の plugin を追加して・削除して・一覧を見せて」と頼むと、上の【要対応】に確認が出ます。承認すると ccc2 が追加し、プラグイン構成を再生成します。Epic Agent には次に起動するときから、動いている Main session には起動し直すと効きます（済んだ後に聞きます）。",
            ))
            .when_some(self.note.clone(), |d, (ok, s)| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(if ok { theme::ok() } else { theme::danger() })
                        .child(s),
                )
            });
        // 【要対応】（該当があるときだけ・一番上）
        let att = self.attention(cx);
        if !att.is_empty() {
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(theme::warn())
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::warn())
                            .child("【要対応】"),
                    )
                    .children(att),
            );
        } else {
            body = body.child(hint("確認待ち・作業中の申請はありません。"));
        }
        body = body.children(self.tree_section(cx));
        body = body
            .child(div().mt_2().font_weight(FontWeight::SEMIBOLD).child("marketplace を追加"))
            .child(hint(
                "store（~/.ccc2/plugins/store）に marketplace を追加します。押したときだけネットワークを使います（claude plugin marketplace add）。",
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(360.)).child(self.mkt_source.clone()))
                    .child(button(
                        "pl-mkt-add",
                        "追加",
                        theme::accent(),
                        cx.listener(|this, _, _, cx| this.add_marketplace(cx)),
                    )),
            );
        body = body.children(self.search_section(cx));
        body = body.children(self.orphan_servers(cx));
        body = body.child(
            div()
                .mt_4()
                .pt_2()
                .border_t_1()
                .border_color(theme::border())
                .font_weight(FontWeight::SEMIBOLD)
                .child("アカウント全体の設定"),
        );
        body = body
            .children(self.gateway_section(cx))
            .children(self.connectors_section(cx))
            .children(self.migrate_section(cx));
        if !self.recent.is_empty() {
            let open = self.recent_open;
            body = body.child(
                div()
                    .id("pl-recent")
                    .mt_2()
                    .flex()
                    .gap_2()
                    .cursor_pointer()
                    .font_weight(FontWeight::SEMIBOLD)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.recent_open = !this.recent_open;
                        cx.notify();
                    }))
                    .child(caret(open))
                    .child(format!("最近の依頼（{}）", self.recent.len())),
            );
            if open {
                for r in &self.recent {
                    body = body.child(hint(&format!(
                        "{} {}: {}{}",
                        r.label(),
                        r.title(),
                        r.state.label(),
                        if r.result.is_empty() {
                            String::new()
                        } else {
                            format!("（{}）", r.result)
                        }
                    )));
                }
            }
        }
        body
    }
}

/// Task Board を開く。開けない理由（新しいバージョンの ccc2 が上げた board.db など）を文にして返す。
fn open_board(db: &std::path::Path) -> Result<Board, String> {
    Board::open(db).map_err(|e| format!("Task Board（{}）を開けません: {e}", db.display()))
}

/// plugin の欄に出す依頼。
#[derive(Debug, Default)]
struct Loaded {
    /// 確認待ち・作業中
    active: Vec<PluginRequest>,
    /// 起動し直しを聞いているもの
    restart: Vec<PluginRequest>,
    /// 最近の依頼（済んだもの・断ったものなど）
    recent: Vec<PluginRequest>,
}

/// 依頼を読む。開けない・読めないときは Err（画面で「（なし）」にせず理由を出すため）。
fn load_requests(db: &std::path::Path) -> Result<Loaded, String> {
    let b = open_board(db)?;
    let e = |e: ccc2_board::Error| format!("plugin の依頼を読めません: {e}");
    Ok(Loaded {
        active: b.plugin_requests_active().map_err(e)?,
        restart: b.plugin_restart_questions().map_err(e)?,
        recent: b
            .plugin_requests_recent(5)
            .map_err(e)?
            .into_iter()
            .filter(|r| !matches!(r.state, RequestState::Open | RequestState::Approved))
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ccc2_board::plugins::PluginOp;

    fn request(b: &Board, plugin: &str) -> PluginRequest {
        b.add_plugin_request(&NewPluginRequest {
            op: Some(PluginOp::Install),
            plugin: plugin.into(),
            target: "both".into(),
            reason: "試験".into(),
            source: "catalog".into(),
            detail: "中身".into(),
        })
        .unwrap()
    }

    /// Main の道具（ccc2-mcp）が書いた open の依頼が、画面の読み方で「確認待ち・作業中」に出る。
    #[test]
    fn open_request_is_listed() {
        let d = tempfile::tempdir().unwrap();
        let db = d.path().join("board.db");
        {
            let b = Board::open(&db).unwrap();
            let p1 = request(&b, "a@m");
            b.approve_plugin_request(p1.id).unwrap();
            b.finish_plugin_request(p1.id, true, "済み", "main")
                .unwrap();
            request(&b, "b@m");
        }
        let l = load_requests(&db).unwrap();
        assert_eq!(
            l.active
                .iter()
                .map(|r| (r.plugin.as_str(), r.state))
                .collect::<Vec<_>>(),
            vec![("b@m", RequestState::Open)]
        );
        assert_eq!(l.recent.len(), 1);
        assert_eq!(l.recent[0].plugin, "a@m");
    }

    /// Epic #241 の再現: 新しいバージョンの ccc2 が board.db を上げた後に、古い画面が開くと Board::open が失敗する。
    /// 前はそれを握りつぶして「（0）（なし）」にしていた。今は理由を返す。
    #[test]
    fn newer_board_is_an_error_not_empty() {
        let d = tempfile::tempdir().unwrap();
        let db = d.path().join("board.db");
        {
            let b = Board::open(&db).unwrap();
            request(&b, "b@m");
        }
        {
            let c = rusqlite::Connection::open(&db).unwrap();
            let v: i64 = c
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            c.pragma_update(None, "user_version", v + 1).unwrap();
        }
        let e = load_requests(&db).unwrap_err();
        assert!(e.contains("新しいバージョン"), "{e}");
    }

    /// 表の作りが合わず依頼の行を読めないときも、空ではなく Err になる。
    #[test]
    fn unreadable_rows_are_an_error() {
        let d = tempfile::tempdir().unwrap();
        let db = d.path().join("board.db");
        {
            let b = Board::open(&db).unwrap();
            request(&b, "b@m");
        }
        {
            let c = rusqlite::Connection::open(&db).unwrap();
            c.execute("UPDATE plugin_requests SET created_at = 'x'", [])
                .unwrap();
        }
        let e = load_requests(&db).unwrap_err();
        assert!(e.contains("plugin の依頼を読めません"), "{e}");
    }
}

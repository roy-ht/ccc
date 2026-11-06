//! メイン画面: Task Board。
//!
//! ```text
//! ┌ ヘッダー: アカウント（色・レベル）/ 実行基盤 / 表示の切り替え ───────────────────┐
//! │ア│ 左のパネル:           │ 中央: Task Board（待機・実行中・ │ 右: 選んだ要素の詳細 │
//! │イ│ Main session との会話 │       要判断・終わったもの）     │ （選んだときだけ）   │
//! │コ│ / 最近の動き          │       または 履歴 / 変更スタック │                      │
//! │ン│ / ccc2 の記録         │                                  │                      │
//! └──┴───────────────────────┴──────────────────────────────────┴──────────────────────┘
//! ```
//!
//! 左端のアイコンで左のパネルの中身を切り替える。要素を右クリックして「この要素について質問」を
//! 選ぶと、Main session の入力欄にその要素が対象として付き、次に送る文が質問として届く。

use super::text_input::{Submitted, TextInput};
use super::workspace;
use super::{ago, kind_color, short_path, state_color, tail_lines, theme};
use crate::auth::AuthState;
use crate::config::{Account, Paths};
use crate::launch;
use crate::orchestrator::{AgentView, Cmd, RtState, SharedRef};
use crate::stack::{self, RepoStack};
use ccc2_board::*;
use gpui::{
    AnyElement, App, Context, Entity, Focusable, FontWeight, IntoElement, MouseButton,
    MouseDownEvent, Pixels, Point, Rgba, SharedString, Subscription, Window, div, prelude::*, px,
    rgb,
};
use std::collections::HashMap;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Board,
    History,
    Stack,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sel {
    None,
    Task(i64),
    Change(i64),
    Bundle(i64),
    Project(i64),
}

impl Sel {
    fn reference(self) -> Option<String> {
        match self {
            Sel::None => None,
            Sel::Task(id) => Some(format!("task:{id}")),
            Sel::Change(id) => Some(format!("change:{id}")),
            Sel::Bundle(id) => Some(format!("bundle:{id}")),
            Sel::Project(id) => Some(format!("project:{id}")),
        }
    }
}

/// ボードに出す範囲。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// Project ごとの動いているタスク
    Summary,
    Project(i64),
    /// Project に属さないタスク（Project を入れる前に作ったもの）
    Unassigned,
}

impl Scope {
    fn project_name(self, app: &BoardApp) -> Option<String> {
        match self {
            Scope::Project(id) => app.project(id).map(|p| p.name.clone()),
            _ => None,
        }
    }
}

/// Project の作成・編集の欄。
struct ProjectForm {
    editing: Option<i64>,
    error: Option<String>,
    confirm_delete: bool,
}

/// 左のパネルに出すもの。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Main,
    Activity,
    Log,
    Links,
}

pub struct BoardApp {
    account: Account,
    accounts: Vec<Account>,
    board: Board,
    shared: SharedRef,
    tx: Sender<Cmd>,
    data_version: i64,
    stack_rev: u64,
    last_reload: Instant,
    tasks: Vec<Task>,
    projects: Vec<Project>,
    /// Main session が今どの Project について動いているか（と、その時刻）
    focus: Option<(Project, i64)>,
    scope: Scope,
    project_form: Option<ProjectForm>,
    pf_name: Entity<TextInput>,
    pf_host: Entity<TextInput>,
    pf_dir: Entity<TextInput>,
    recent: Vec<Message>,
    /// このアカウントが関わる、アカウントをまたぐ連携
    links: Vec<Link>,
    level_alert_seen: u64,
    thread: Vec<Message>,
    stacks: Vec<RepoStack>,
    diff_stats: HashMap<i64, String>,
    agents: HashMap<String, AgentView>,
    runtime: RtState,
    log: Vec<(i64, String)>,
    view: View,
    sel: Sel,
    side: Side,
    /// Main session に質問するときの対象（右クリックの「この要素について質問」で付く）
    ask: Option<Sel>,
    /// 右クリックのメニュー（対象と、出す位置）
    menu: Option<(Sel, Point<Pixels>)>,
    show_screen: bool,
    accounts_open: bool,
    instr_input: Entity<TextInput>,
    main_input: Entity<TextInput>,
    login_input: Entity<TextInput>,
    auth: AuthState,
    auth_stalled: Vec<String>,
    profile_error: Option<String>,
    last_read: HashMap<String, Instant>,
    flash: Option<(Instant, String)>,
    _subs: Vec<Subscription>,
}

impl BoardApp {
    pub fn new(
        account: Account,
        paths: Paths,
        shared: SharedRef,
        tx: Sender<Cmd>,
        cx: &mut Context<Self>,
    ) -> Self {
        let board = Board::open(&paths.board_db()).expect("open board");
        let instr_input = cx.new(|cx| {
            TextInput::new(cx, "担当の Task Agent に指示する…（Enter で送信）").multiline()
        });
        let main_input = cx.new(|cx| {
            TextInput::new(
                cx,
                "Main session に話しかける（Enter で送信・Shift+Enter で改行）",
            )
            .multiline()
        });
        let login_input =
            cx.new(|cx| TextInput::new(cx, "コードを求められたら、ここに貼り付けて Enter"));
        let pf_name =
            cx.new(|cx| TextInput::new(cx, "名前（例: web）。「web の #11」のように呼ぶ"));
        let pf_host =
            cx.new(|cx| TextInput::new(cx, "接続先（~/.ssh/config の Host 名）。空ならローカル"));
        let pf_dir = cx.new(|cx| TextInput::new(cx, "ディレクトリ（絶対パス）"));
        let mut subs = vec![];
        for i in [&pf_name, &pf_host, &pf_dir] {
            subs.push(cx.subscribe(i, |this, _, _: &Submitted, cx| this.save_project(cx)));
        }
        subs.extend([
            cx.subscribe(&login_input, |this, _, ev: &Submitted, _| {
                let _ = this.tx.send(Cmd::Send {
                    agent: launch::LOGIN.into(),
                    text: ev.0.clone(),
                });
                this.flash("ログインの画面に送りました");
            }),
            cx.subscribe(&instr_input, |this, _, ev: &Submitted, cx| {
                this.submit_instruction(ev.0.clone(), cx)
            }),
            cx.subscribe(&main_input, |this, _, ev: &Submitted, cx| {
                this.submit_main(ev.0.clone(), cx)
            }),
        ]);
        // 定期的に読み直す
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
                if this.update(cx, |v, cx| v.tick(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        let mut app = BoardApp {
            account,
            accounts: crate::config::Config::load()
                .map(|c| c.accounts)
                .unwrap_or_default(),
            board,
            shared,
            tx,
            data_version: -1,
            stack_rev: u64::MAX,
            last_reload: Instant::now(),
            tasks: vec![],
            projects: vec![],
            focus: None,
            scope: Scope::Summary,
            project_form: None,
            pf_name,
            pf_host,
            pf_dir,
            recent: vec![],
            links: vec![],
            level_alert_seen: 0,
            thread: vec![],
            stacks: vec![],
            diff_stats: HashMap::new(),
            agents: HashMap::new(),
            runtime: RtState::Starting,
            log: vec![],
            view: View::Board,
            sel: Sel::None,
            side: Side::Main,
            ask: None,
            menu: None,
            show_screen: false,
            accounts_open: false,
            instr_input,
            main_input,
            login_input,
            auth: AuthState::Unknown,
            auth_stalled: vec![],
            profile_error: None,
            last_read: HashMap::new(),
            flash: None,
            _subs: subs,
        };
        app.reload();
        app
    }

    // ---- データ ----------------------------------------------------------

    fn reload(&mut self) {
        self.tasks = self.board.list_tasks().unwrap_or_default();
        self.projects = self.board.list_projects().unwrap_or_default();
        self.focus = self.board.main_focus().ok().flatten();
        if let Scope::Project(id) = self.scope
            && !self.projects.iter().any(|p| p.id == id)
        {
            self.scope = Scope::Summary;
        }
        self.recent = self.board.recent_messages(60).unwrap_or_default();
        self.links = Exchange::open(&crate::config::root().join("exchange.db"))
            .and_then(|x| x.for_account(&self.account.id))
            .unwrap_or_default();
        self.stacks = stack::overview(&self.board);
        self.reload_thread();
        self.last_reload = Instant::now();
    }

    fn reload_thread(&mut self) {
        self.thread = match self.sel {
            Sel::None => vec![],
            Sel::Task(id) => self.board.messages_for_task(id).unwrap_or_default(),
            s => self
                .board
                .messages_for_reference(&s.reference().unwrap())
                .unwrap_or_default(),
        };
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        let v = self.board.data_version().unwrap_or(0);
        let (rt, agents, log, stack_rev, auth, stalled) = {
            let s = self.shared.lock().unwrap();
            (
                s.runtime.clone(),
                s.agents.clone(),
                s.log.iter().rev().take(30).cloned().collect::<Vec<_>>(),
                s.stack_rev,
                s.auth.clone(),
                s.auth_stalled.clone(),
            )
        };
        self.profile_error = self.shared.lock().unwrap().profile_error.clone();
        self.auth = auth;
        self.auth_stalled = stalled;
        let changed = v != self.data_version
            || stack_rev != self.stack_rev
            || self.last_reload.elapsed() > Duration::from_secs(5);
        self.data_version = v;
        self.stack_rev = stack_rev;
        if changed {
            self.reload();
        }
        self.runtime = rt;
        self.agents = agents;
        self.log = log;
        // 起動中にレベルが書き換えられて戻したときは知らせる
        for (n, m) in crate::levels::alerts_after(self.level_alert_seen) {
            self.level_alert_seen = n;
            self.flash(m.clone());
            self.shared.lock().unwrap().log(m);
        }
        // 画面の読み直しを頼む: Main は常に、選んだタスクは画面を開いているときだけ
        self.request_read(launch::MAIN, Duration::from_millis(1000));
        if self.auth == AuthState::LoggingIn {
            self.request_read(launch::LOGIN, Duration::from_millis(1000));
        }
        if let (Sel::Task(id), true) = (self.sel, self.show_screen) {
            self.request_read(&format!("task-{id}"), Duration::from_millis(1200));
        }
        cx.notify();
    }

    fn request_read(&mut self, agent: &str, every: Duration) {
        if self
            .last_read
            .get(agent)
            .is_some_and(|t| t.elapsed() < every)
        {
            return;
        }
        if !self.agents.get(agent).is_some_and(|a| a.live) {
            return;
        }
        self.last_read.insert(agent.to_string(), Instant::now());
        let _ = self.tx.send(Cmd::Read {
            agent: agent.to_string(),
        });
    }

    fn task(&self, id: i64) -> Option<&Task> {
        self.tasks.iter().find(|t| t.id == id)
    }

    /// アカウントの表示（名前とレベル）。レベルは起動時に固定したもの。
    fn account_label(&self, id: &str) -> String {
        let a = self.accounts.iter().find(|a| a.id == id);
        let name = a
            .map(|a| a.label().to_string())
            .unwrap_or_else(|| id.to_string());
        let level = crate::levels::level_of(id)
            .or(a.map(|a| a.level))
            .map(|l| l.label())
            .unwrap_or("?");
        format!("{name}（{level}）")
    }

    /// このタスクに結び付いた連携（受けた側・頼んだ側のどちらでも）。
    fn links_for_task(&self, task_id: i64) -> Vec<&Link> {
        let me = &self.account.id;
        self.links
            .iter()
            .filter(|l| {
                (l.worker_account == *me && l.worker_task_id == Some(task_id))
                    || (l.source_account == *me && l.source_task_id == Some(task_id))
            })
            .collect()
    }

    /// 連携 1 件の表示（自分から見える範囲だけ）。
    fn link_row(&self, l: &Link) -> AnyElement {
        let me = &self.account.id;
        let incoming = l.worker_account == *me;
        let (dir, other) = if incoming {
            (
                match l.origin {
                    LinkOrigin::Handoff => "← 引き継ぎを受けた",
                    LinkOrigin::Take => "← 請け負った",
                },
                &l.source_account,
            )
        } else {
            (
                match l.origin {
                    LinkOrigin::Handoff => "→ 引き継ぎを頼んだ",
                    LinkOrigin::Take => "→ 請け負われた",
                },
                &l.worker_account,
            )
        };
        let color = match l.state.as_str() {
            "requested" => theme::warn(),
            "running" | "pending" => theme::accent(),
            "needs_decision" => theme::warn(),
            "done" => theme::ok(),
            _ => theme::dim(),
        };
        let tasks = match (incoming, l.source_task_id, l.worker_task_id) {
            (true, s, w) => format!(
                "{}{}",
                s.map(|t| format!("相手の #{t}")).unwrap_or_default(),
                w.map(|t| format!(" → 自分の #{t}")).unwrap_or_default()
            ),
            (false, s, _) => s.map(|t| format!("自分の #{t}")).unwrap_or_default(),
        };
        // 頼んだ側には、自分が書いた依頼のタイトルだけを出す（相手の作業の内容は持っていない）
        let title = (l.origin == LinkOrigin::Handoff).then(|| l.title.clone());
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
                    .child(
                        div()
                            .text_color(theme::muted())
                            .child(format!("link #{}", l.id)),
                    )
                    .child(chip(l.state_label(), color))
                    .child(div().text_color(theme::dim()).child(dir))
                    .child(div().child(self.account_label(other)))
                    .child(div().flex_1())
                    .child(div().text_color(theme::muted()).child(ago(l.updated_at))),
            )
            .when_some(title, |d, t| d.child(div().child(t)))
            .when(!tasks.is_empty(), |d| {
                d.child(div().text_xs().text_color(theme::dim()).child(tasks))
            })
            .when(!incoming, |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme::muted())
                        .child("相手の作業の内容は見えません（状態だけが届きます）"),
                )
            })
            .into_any_element()
    }

    /// 左のパネル: アカウントをまたぐ連携。
    fn links_panel(&self) -> AnyElement {
        let mut d = div().flex().flex_col().gap_2();
        let my_level = crate::levels::level_of(&self.account.id)
            .unwrap_or(self.account.level)
            .label();
        d = d.child(div().text_xs().text_color(theme::dim()).child(format!(
            "このアカウントはレベル {my_level}。自分以下のレベルの Task Board は Main session が読めます。自分以上のレベルへは引き継げます（返ってくるのは状態だけ）。頼むときは Main session に「このタスクを〇〇のアカウントに引き継いで」と話しかけてください。"
        )));
        if self.links.is_empty() {
            d = d.child(div().text_color(theme::dim()).child("まだありません"));
        }
        for l in &self.links {
            d = d.child(self.link_row(l));
        }
        side_frame("アカウント連携", d.into_any_element())
    }

    fn project(&self, id: i64) -> Option<&Project> {
        self.projects.iter().find(|p| p.id == id)
    }

    fn task_project(&self, t: &Task) -> Option<&Project> {
        t.project_id.and_then(|p| self.project(p))
    }

    /// 画面に出す要素の名前（質問の対象など）。
    fn sel_label(&self, sel: Sel) -> String {
        let with_project =
            |id: i64, s: String| match self.task(id).and_then(|t| self.task_project(t)) {
                Some(p) => format!("{} の {s}", p.name),
                None => s,
            };
        match sel {
            Sel::None => "全体".to_string(),
            Sel::Task(id) => with_project(id, format!("タスク #{id}")),
            Sel::Change(id) => format!("Change #{id}"),
            Sel::Bundle(id) => format!("Bundle #{id}"),
            Sel::Project(id) => match self.project(id) {
                Some(p) => format!("Project {}", p.name),
                None => format!("Project #{id}"),
            },
        }
    }

    /// 今の範囲に入るタスク。
    fn in_scope(&self, t: &Task) -> bool {
        match self.scope {
            Scope::Summary => true,
            Scope::Project(id) => t.project_id == Some(id),
            Scope::Unassigned => t.project_id.is_none(),
        }
    }

    fn set_scope(&mut self, scope: Scope, cx: &mut Context<Self>) {
        self.scope = scope;
        self.project_form = None;
        self.menu = None;
        cx.notify();
    }

    // ---- Project ---------------------------------------------------------

    fn open_project_form(&mut self, editing: Option<i64>, cx: &mut Context<Self>) {
        self.menu = None;
        let p = editing.and_then(|id| self.project(id).cloned());
        let (name, host, dir) = match &p {
            Some(p) => (
                p.name.clone(),
                p.host.clone().unwrap_or_default(),
                p.dir.clone(),
            ),
            None => (String::new(), String::new(), String::new()),
        };
        self.pf_name.update(cx, |i, cx| i.set_text(&name, cx));
        self.pf_host.update(cx, |i, cx| i.set_text(&host, cx));
        self.pf_dir.update(cx, |i, cx| i.set_text(&dir, cx));
        self.project_form = Some(ProjectForm {
            editing,
            error: None,
            confirm_delete: false,
        });
        cx.notify();
    }

    fn save_project(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.project_form.as_mut() else {
            return;
        };
        let host = self.pf_host.read(cx).text().trim().to_string();
        let np = NewProject {
            name: self.pf_name.read(cx).text().trim().to_string(),
            host: (!host.is_empty()).then_some(host),
            dir: self.pf_dir.read(cx).text().trim().to_string(),
        };
        if np.host.is_none() && !np.dir.is_empty() && !std::path::Path::new(&np.dir).is_dir() {
            form.error = Some(format!("ディレクトリがありません: {}", np.dir));
            cx.notify();
            return;
        }
        let res = match form.editing {
            Some(id) => self.board.update_project(id, &np),
            None => self.board.create_project(&np),
        };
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

    fn delete_project(&mut self, cx: &mut Context<Self>) {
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
                self.flash("Project を消しました（終わったタスクは「Project なし」に移ります）");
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
    fn pick_dir(&mut self, cx: &mut Context<Self>) {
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

    fn select(&mut self, sel: Sel, cx: &mut Context<Self>) {
        self.sel = sel;
        self.menu = None;
        self.reload_thread();
        if let Sel::Change(id) = sel
            && !self.diff_stats.contains_key(&id)
            && let Ok(c) = self.board.get_change(id)
        {
            self.diff_stats.insert(id, stack::change_diff_stat(&c));
        }
        cx.notify();
    }

    /// 要素を Main session への質問の対象にして、Main session の入力欄へ移る。
    fn ask_about(&mut self, sel: Sel, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        if sel == Sel::None {
            return;
        }
        self.ask = Some(sel);
        self.side = Side::Main;
        if self.sel != sel && !matches!(sel, Sel::Project(_)) {
            self.select(sel, cx);
        }
        let fh = self.main_input.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
        cx.notify();
    }

    /// 右クリックのメニューを開く。
    fn open_menu(&mut self, sel: Sel, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.menu = Some((sel, at));
        cx.notify();
    }

    fn flash(&mut self, s: impl Into<String>) {
        self.flash = Some((Instant::now(), s.into()));
    }

    // ---- 操作 ------------------------------------------------------------

    /// 要素についての質問を Main session に送る（答えは要素の「やり取り」にも残る）。
    fn submit_question(&mut self, target: Sel, text: String) {
        let task_id = match target {
            Sel::Task(id) => Some(id),
            Sel::Change(id) => self.board.get_change(id).ok().and_then(|c| c.task_id),
            _ => None,
        };
        let res = self.board.add_message(&NewMessage {
            task_id,
            kind: MessageKind::Question,
            author: "human".into(),
            body: text,
            reference: target.reference(),
            notify_main: true,
        });
        match res {
            Ok(_) => self.flash(format!(
                "{} についての質問を Main session に送りました",
                self.sel_label(target)
            )),
            Err(e) => self.flash(format!("送れませんでした: {e}")),
        }
        self.reload();
    }

    fn submit_instruction(&mut self, text: String, cx: &mut Context<Self>) {
        let Sel::Task(id) = self.sel else { return };
        let Some(t) = self.task(id).cloned() else {
            return;
        };
        if t.state.is_finished() {
            return;
        }
        let _ = self.board.add_message(&NewMessage {
            task_id: Some(id),
            kind: MessageKind::Instruction,
            author: "human".into(),
            body: text.clone(),
            reference: None,
            notify_main: false,
        });
        let _ = self
            .board
            .enqueue(&t.agent_name(), &format!("[ccc] 人間からの指示: {text}"));
        self.flash(format!("タスク #{id} の Task Agent に指示を送りました"));
        self.reload();
        cx.notify();
    }

    fn submit_main(&mut self, text: String, cx: &mut Context<Self>) {
        if let Some(target) = self.ask.take() {
            self.submit_question(target, text);
            cx.notify();
            return;
        }
        match self.board.enqueue(launch::MAIN, &text) {
            Ok(_) => self.flash("Main session に送りました"),
            Err(e) => self.flash(format!("送れませんでした: {e}")),
        }
        cx.notify();
    }

    fn keys(&mut self, agent: &str, keys: &[&str]) {
        let _ = self.tx.send(Cmd::Keys {
            agent: agent.into(),
            keys: keys.iter().map(|s| s.to_string()).collect(),
        });
    }

    fn cancel_task(&mut self, id: i64, cx: &mut Context<Self>) {
        let _ = self.board.set_task_state(id, TaskState::Cancelled);
        let _ = self.board.add_message(&NewMessage {
            task_id: Some(id),
            kind: MessageKind::System,
            author: "human".into(),
            body: "人間が中止しました。".into(),
            reference: None,
            notify_main: true,
        });
        self.reload();
        cx.notify();
    }

    fn retry_task(&mut self, id: i64, cx: &mut Context<Self>) {
        let _ = self.board.set_task_agent(id, None);
        let _ = self.board.set_task_state(id, TaskState::Pending);
        let _ = self.board.set_meta(&format!("change_registered:{id}"), "");
        let _ = self.board.add_message(&NewMessage {
            task_id: Some(id),
            kind: MessageKind::System,
            author: "human".into(),
            body: "人間がやり直しを指示しました。".into(),
            reference: None,
            notify_main: true,
        });
        self.reload();
        cx.notify();
    }

    fn decide_bundle(&mut self, id: i64, approve: bool, cx: &mut Context<Self>) {
        let state = if approve {
            BundleState::Approved
        } else {
            BundleState::Rejected
        };
        let _ = self.board.set_bundle_state(id, state, None, None);
        let _ = self.board.add_message(&NewMessage {
            task_id: None,
            kind: MessageKind::System,
            author: "human".into(),
            body: format!(
                "Bundle #{id} を{}しました。",
                if approve { "承認" } else { "却下" }
            ),
            reference: Some(format!("bundle:{id}")),
            notify_main: !approve,
        });
        self.reload();
        cx.notify();
    }

    fn open_explorer(&mut self, dir: String, cx: &mut Context<Self>) {
        super::explorer::open(dir, self.account.color, cx);
    }

    /// 別のアカウントのウィンドウを開く（開いていれば前に出す）。
    fn open_account(&mut self, id: String, cx: &mut Context<Self>) {
        self.accounts_open = false;
        if let Err(e) = workspace::open_account(&id, cx) {
            self.flash(e);
        }
    }

    /// 設定画面を開く（このアカウントのタブを選んだ状態で）。
    fn open_settings(&mut self, cx: &mut Context<Self>) {
        workspace::open_settings(Some(self.account.id.clone()), cx);
    }

    // ---- 描画 ------------------------------------------------------------

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let acct = &self.account;
        let (rt_label, rt_color) = match &self.runtime {
            RtState::Starting => ("実行基盤: 起動中".to_string(), theme::warn()),
            RtState::Ready => ("実行基盤: 接続中".to_string(), theme::ok()),
            RtState::Error(e) => (format!("実行基盤: {}", first_line(e)), theme::danger()),
        };
        let counts = |s: TaskState| self.tasks.iter().filter(|t| t.state == s).count();
        let decide = counts(TaskState::NeedsDecision);
        let tab = |label: String, v: View, cx: &mut Context<Self>| {
            let active = self.view == v;
            div()
                .id(SharedString::from(format!("tab-{label}")))
                .px_3()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .text_color(if active { theme::text() } else { theme::dim() })
                .when(active, |d| d.bg(theme::card()))
                .hover(|d| d.bg(theme::card_hover()))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.view = v;
                    cx.notify();
                }))
        };
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .h(px(46.))
            .px_4()
            .border_b_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .child(div().w(px(6.)).h(px(26.)).rounded_sm().bg(rgb(acct.color)))
            .child(
                div()
                    .font_weight(FontWeight::BOLD)
                    .text_size(px(15.))
                    .child("ccc2"),
            )
            .child(
                div()
                    .id("account")
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|d| d.bg(theme::card_hover()))
                    .child(acct.label().to_string())
                    .child(chip(
                        &format!("レベル {}", acct.level.label()),
                        rgb(acct.color),
                    ))
                    .child(div().text_color(theme::dim()).child("▾"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.accounts_open = !this.accounts_open;
                        cx.notify();
                    })),
            )
            .child(chip(&rt_label, rt_color))
            .child(
                div()
                    .id("auth-chip")
                    .cursor_pointer()
                    .child(chip(&self.auth.label(), auth_color(&self.auth)))
                    .on_click(cx.listener(|this, _, _, cx| this.open_settings(cx))),
            )
            .child(div().flex_1())
            .child(tab(
                format!(
                    "ボード{}",
                    if decide > 0 {
                        format!("（要判断 {decide}）")
                    } else {
                        String::new()
                    }
                ),
                View::Board,
                cx,
            ))
            .child(tab(format!("履歴 {}", self.tasks.len()), View::History, cx))
            .child(tab(
                format!(
                    "変更スタック {}",
                    self.stacks
                        .iter()
                        .map(|s| s
                            .changes
                            .iter()
                            .filter(|c| c.state != ChangeState::Merged)
                            .count())
                        .sum::<usize>()
                ),
                View::Stack,
                cx,
            ))
            .child(
                div()
                    .id("config")
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .text_color(theme::dim())
                    .hover(|d| d.bg(theme::card_hover()))
                    .child("設定")
                    .on_click(cx.listener(|this, _, _, cx| this.open_settings(cx))),
            )
    }

    fn accounts_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut menu = div()
            .absolute()
            .top(px(44.))
            .left(px(60.))
            .w(px(300.))
            .p_2()
            .rounded_lg()
            .border_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .shadow_lg()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(theme::dim())
                    .child("別のアカウントは別のウィンドウで開きます（Task Board は共有しません）"),
            );
        for a in self.accounts.iter().filter(|a| a.id != self.account.id) {
            let name = a.id.clone();
            menu = menu.child(
                div()
                    .id(SharedString::from(format!("acct-{}", a.id)))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|d| d.bg(theme::card_hover()))
                    .child(div().w(px(4.)).h(px(16.)).rounded_sm().bg(rgb(a.color)))
                    .child(a.label().to_string())
                    .child(
                        div()
                            .text_color(theme::dim())
                            .text_xs()
                            .child(format!("レベル {}", a.level.label())),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_account(name.clone(), cx);
                        cx.notify();
                    })),
            );
        }
        menu.into_any_element()
    }

    fn board_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let day = 24 * 3600 * 1000;
        let now = now_ms();
        let col =
            |title: &str, color: Rgba, mut tasks: Vec<&Task>, id: &str, cx: &mut Context<Self>| {
                tasks.sort_by_key(|t| std::cmp::Reverse(t.updated_at));
                let count = tasks.len();
                let cards: Vec<AnyElement> = tasks
                    .into_iter()
                    .map(|t| self.card(t, cx).into_any_element())
                    .collect();
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(210.))
                    .gap_2()
                    .p_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_1()
                            .whitespace_nowrap()
                            .child(div().w(px(8.)).h(px(8.)).rounded_full().bg(color))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title.to_string()),
                            )
                            .child(div().text_color(theme::dim()).child(count.to_string())),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("col-{id}")))
                            .flex()
                            .flex_col()
                            .gap_2()
                            .flex_1()
                            .overflow_y_scroll()
                            .children(cards),
                    )
            };
        let by = |s: TaskState| {
            self.tasks
                .iter()
                .filter(move |t| t.state == s && self.in_scope(t))
                .collect::<Vec<_>>()
        };
        let finished: Vec<&Task> = self
            .tasks
            .iter()
            .filter(|t| {
                self.in_scope(t)
                    && t.state.is_finished()
                    && t.finished_at.unwrap_or(t.updated_at) > now - day
            })
            .collect();
        let empty = !self.tasks.iter().any(|t| self.in_scope(t));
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
                            Some(n) => format!("{n} のタスクはまだありません。左の Main session に「{n} の〇〇を直して」のように話しかけてください。Main session がタスクに分けて Task Agent に任せ、ここに並びます。"),
                            None => "タスクはありません。".to_string(),
                        }),
                )
            })
            .child(
                div()
                    .id("board-columns")
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h_0()
                    .overflow_x_scroll()
                    .child(col("待機", theme::dim(), by(TaskState::Pending), "pending", cx))
                    .child(col("実行中", theme::accent(), by(TaskState::Running), "running", cx))
                    .child(col("要判断", theme::warn(), by(TaskState::NeedsDecision), "decide", cx))
                    .child(col("終わったもの（24 時間）", theme::ok(), finished, "finished", cx)),
            )
    }

    fn card(&self, t: &Task, cx: &mut Context<Self>) -> impl IntoElement {
        let id = t.id;
        let selected = self.sel == Sel::Task(id);
        let agent = self.agents.get(&t.agent_name());
        let activity = agent_activity(agent, t);
        let open_q = self
            .thread_counts(id)
            .filter(|n| *n > 0)
            .map(|n| chip(&format!("質問 {n}"), theme::violet()).into_any_element());
        div()
            .id(("task", id as u64))
            .flex()
            .flex_col()
            .gap_1()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_color(if selected {
                theme::accent()
            } else {
                theme::border()
            })
            .bg(if selected {
                theme::card_selected()
            } else {
                theme::card()
            })
            .hover(|d| d.bg(theme::card_hover()))
            .overflow_hidden()
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| this.select(Sel::Task(id), cx)))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    this.open_menu(Sel::Task(id), e.position, cx)
                }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_color(theme::dim())
                            .text_xs()
                            .child(format!("#{id}")),
                    )
                    .child(chip(t.state.label(), state_color(t.state)))
                    .when(t.branch.is_some(), |d| {
                        d.child(chip("worktree", theme::dim()))
                    })
                    .children(open_q)
                    .children(self.links_for_task(id).first().map(|l| {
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
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_color(theme::dim())
                            .text_xs()
                            .child(ago(t.updated_at)),
                    ),
            )
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .line_clamp(2)
                    .child(t.title.clone()),
            )
            .when_some(activity, |d, a| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme::dim())
                        .line_clamp(2)
                        .child(a),
                )
            })
            .child(
                div()
                    .text_xs()
                    .text_color(theme::muted())
                    .truncate()
                    .child(short_path(&t.cwd)),
            )
    }

    fn thread_counts(&self, task_id: i64) -> Option<usize> {
        // 人間の質問のうち、まだ答えが無いもの
        let qs: Vec<&Message> = self
            .recent
            .iter()
            .filter(|m| m.task_id == Some(task_id) && m.kind == MessageKind::Question)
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

    /// ボードの上の、今の Project の見出し。
    fn scope_header(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Scope::Project(id) = self.scope else {
            return None;
        };
        let p = self.project(id)?.clone();
        let pid = p.id;
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .pt_3()
                .child(div().w(px(4.)).h(px(18.)).rounded_sm().bg(rgb(p.color)))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(15.))
                        .child(p.name.clone()),
                )
                .child(
                    div()
                        .min_w_0()
                        .text_xs()
                        .text_color(theme::dim())
                        .truncate()
                        .child(if p.is_remote() {
                            p.location()
                        } else {
                            short_path(&p.dir)
                        }),
                )
                .when(p.is_remote(), |d| {
                    d.child(chip("リモート（実行は未対応）", theme::warn()))
                })
                .child(div().flex_1())
                .child(button(
                    "project-ask",
                    "この Project について質問",
                    theme::violet(),
                    cx.listener(move |this, _, window, cx| {
                        this.ask_about(Sel::Project(pid), window, cx)
                    }),
                ))
                .child(button(
                    "project-edit",
                    "編集",
                    theme::dim(),
                    cx.listener(move |this, _, _, cx| this.open_project_form(Some(pid), cx)),
                ))
                .into_any_element(),
        )
    }

    /// ボードの左端の Project の一覧。
    fn project_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let count = |pid: Option<i64>, st: TaskState| {
            self.tasks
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
        let counts_line = |run: usize, dec: usize, wait: usize| {
            let mut parts = vec![];
            if dec > 0 {
                parts.push(chip(&format!("要判断 {dec}"), theme::warn()).into_any_element());
            }
            if run > 0 {
                parts.push(chip(&format!("実行 {run}"), theme::accent()).into_any_element());
            }
            if wait > 0 {
                parts.push(chip(&format!("待機 {wait}"), theme::dim()).into_any_element());
            }
            div().flex().flex_wrap().gap_1().children(parts)
        };
        let active_all = self.tasks.iter().filter(|t| !t.state.is_finished()).count();
        let mut col = div()
            .id("project-list")
            .flex()
            .flex_col()
            .gap_1()
            .w(px(190.))
            .flex_shrink_0()
            .h_full()
            .p_2()
            .border_r_1()
            .border_color(theme::border())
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
                            }),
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
                        count(Some(pid), TaskState::Running),
                        count(Some(pid), TaskState::NeedsDecision),
                        count(Some(pid), TaskState::Pending),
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
        if self.tasks.iter().any(|t| t.project_id.is_none()) {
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

    /// サマリー: Project ごとに、終わっていないタスクを並べる。
    fn summary_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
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
                        "Project は作業の対象です（ローカルのディレクトリ、またはリモートの接続先＋ディレクトリ）。Main session はタスクを Project の中に作ります。",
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
        let mut groups: Vec<(Option<&Project>, Vec<&Task>)> = self
            .projects
            .iter()
            .map(|p| {
                (
                    Some(p),
                    self.tasks
                        .iter()
                        .filter(|t| t.project_id == Some(p.id) && !t.state.is_finished())
                        .collect(),
                )
            })
            .collect();
        let loose: Vec<&Task> = self
            .tasks
            .iter()
            .filter(|t| t.project_id.is_none() && !t.state.is_finished())
            .collect();
        if !loose.is_empty() {
            groups.push((None, loose));
        }
        for (p, mut tasks) in groups {
            tasks.sort_by_key(|t| {
                (
                    match t.state {
                        TaskState::NeedsDecision => 0,
                        TaskState::Running => 1,
                        _ => 2,
                    },
                    std::cmp::Reverse(t.updated_at),
                )
            });
            let scope = p.map_or(Scope::Unassigned, |p| Scope::Project(p.id));
            let gid = p.map_or(0, |p| p.id);
            let head = div()
                .id(("summary-head", gid as u64))
                .flex()
                .items_center()
                .gap_2()
                .cursor_pointer()
                .child(
                    div()
                        .w(px(4.))
                        .h(px(18.))
                        .rounded_sm()
                        .bg(p.map_or(theme::dim(), |p| rgb(p.color))),
                )
                .child(
                    div()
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
                .when(p.is_some_and(|p| focus == Some(p.id)), |d| {
                    d.child(chip("💬 Main session の対象", theme::violet()))
                })
                .child(div().flex_1())
                .child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(theme::accent())
                        .child("ボードを開く →"),
                )
                .on_click(cx.listener(move |this, _, _, cx| this.set_scope(scope, cx)));
            let body = if tasks.is_empty() {
                div()
                    .text_xs()
                    .text_color(theme::dim())
                    .child("動いているタスクはありません")
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(
                        tasks
                            .into_iter()
                            .map(|t| div().w(px(280.)).child(self.card(t, cx)).into_any_element()),
                    )
                    .into_any_element()
            };
            root = root.child(div().flex().flex_col().gap_2().child(head).child(body));
        }
        root
    }

    /// Project を作る・編集する欄。
    fn project_form_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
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
        Some(
            div()
                .flex()
                .flex_col()
                .gap_3()
                .m_4()
                .p_4()
                .max_w(px(640.))
                .rounded_lg()
                .border_1()
                .border_color(theme::border())
                .bg(theme::panel())
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(15.))
                        .child(if editing.is_some() {
                            "Project を編集"
                        } else {
                            "Project を作る"
                        }),
                )
                .child(div().text_xs().text_color(theme::dim()).child(
                    "ローカルならディレクトリだけ、リモートなら接続先とディレクトリを決めます。リモートでのタスクの実行はまだ対応していません（登録だけできます）。",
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
                .when_some(f.error.clone(), |d, e| {
                    d.child(div().text_color(theme::danger()).child(e))
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(button(
                            "pf-save",
                            if editing.is_some() { "保存" } else { "作る" },
                            theme::accent(),
                            cx.listener(|this, _, _, cx| this.save_project(cx)),
                        ))
                        .child(button(
                            "pf-cancel",
                            "やめる",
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
                                    "もう一度押すと消します"
                                } else {
                                    "この Project を消す"
                                },
                                theme::danger(),
                                cx.listener(|this, _, _, cx| this.delete_project(cx)),
                            ))
                        }),
                )
                .into_any_element(),
        )
    }

    fn history_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let rows: Vec<AnyElement> = self
            .tasks
            .iter()
            .filter(|t| self.in_scope(t))
            .map(|t| {
                let id = t.id;
                let selected = self.sel == Sel::Task(id);
                let pname = self
                    .task_project(t)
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
                    .on_click(cx.listener(move |this, _, _, cx| this.select(Sel::Task(id), cx)))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                            this.open_menu(Sel::Task(id), e.position, cx)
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
                    .child(div().w(px(260.)).truncate().child(t.title.clone()))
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

    fn stack_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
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
                    .child("変更スタックは空です。worktree を使ったタスクが完了すると、その成果が Change としてここに積まれます。Main session が PR の単位（Bundle）を提案したら、ここで承認します。"),
            );
        }
        for rs in &self.stacks {
            let mut changes = div().flex().flex_col().gap_1();
            for c in &rs.changes {
                let id = c.id;
                let selected = self.sel == Sel::Change(id);
                let color = match c.state {
                    ChangeState::Stacked => theme::accent(),
                    ChangeState::Bundled => theme::violet(),
                    ChangeState::Merged => theme::ok(),
                    ChangeState::Dropped => theme::dim(),
                };
                changes = changes.child(
                    div()
                        .id(("change", id as u64))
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
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.select(Sel::Change(id), cx)),
                        )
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
                        .child(chip(c.state.label(), color))
                        .child(div().flex_1().truncate().child(c.title.clone()))
                        .when_some(c.task_id, |d, t| {
                            d.child(
                                div()
                                    .text_xs()
                                    .text_color(theme::dim())
                                    .child(format!("タスク #{t}")),
                            )
                        })
                        .when(c.conflict.is_some(), |d| {
                            d.child(chip("衝突", theme::danger()))
                        }),
                );
            }
            let mut bundles = div().flex().flex_col().gap_1();
            for b in &rs.bundles {
                let id = b.id;
                let selected = self.sel == Sel::Bundle(id);
                let color = match b.state {
                    BundleState::Proposed => theme::warn(),
                    BundleState::Approved => theme::accent(),
                    BundleState::Created => theme::ok(),
                    BundleState::Rejected | BundleState::Failed => theme::danger(),
                };
                bundles = bundles.child(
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
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.select(Sel::Bundle(id), cx)),
                        )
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
                        .child(chip(b.state.label(), color))
                        .child(div().flex_1().truncate().child(b.title.clone()))
                        .child(div().text_xs().text_color(theme::dim()).child(format!(
                                "Change {}",
                                b.change_ids
                                    .iter()
                                    .map(|i| format!("#{i}"))
                                    .collect::<Vec<_>>()
                                    .join(" ")
                            ))),
                );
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
                    .child(section_title("Change（タスクの成果）"))
                    .child(changes)
                    .child(section_title("Bundle（PR の単位）"))
                    .child(if rs.bundles.is_empty() {
                        div()
                            .text_xs()
                            .text_color(theme::dim())
                            .child("まだ提案はありません")
                            .into_any_element()
                    } else {
                        bundles.into_any_element()
                    }),
            );
        }
        root
    }

    // ---- 右側 ------------------------------------------------------------

    /// 選んだ要素の詳細。選んでいない（または消えた）ときは None。
    fn detail(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        match self.sel {
            Sel::None | Sel::Project(_) => None,
            Sel::Task(id) => self.task(id).map(|t| self.task_detail(t, cx)),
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

    /// 左のパネル: 最近の動き（Task Board のメッセージ）。
    fn activity_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut d = div().flex().flex_col().gap_2();
        if self.recent.is_empty() {
            d = d.child(div().text_color(theme::dim()).child("まだありません"));
        }
        for m in self.recent.iter().take(60) {
            let label = m.task_id.map(|t| format!("#{t}")).unwrap_or_default();
            let task = m.task_id;
            d = d.child(
                div()
                    .id(("recent", m.id as u64))
                    .flex()
                    .gap_2()
                    .p_1()
                    .rounded_md()
                    .when(task.is_some(), |d| {
                        d.cursor_pointer().hover(|d| d.bg(theme::card_hover()))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(t) = task {
                            this.select(Sel::Task(t), cx)
                        }
                    }))
                    .child(
                        div()
                            .w(px(36.))
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(theme::dim())
                            .child(label),
                    )
                    .child(chip(m.kind.label(), kind_color(m.kind)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .line_clamp(3)
                            .child(m.body.clone()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(theme::muted())
                            .child(ago(m.created_at)),
                    ),
            );
        }
        side_frame("最近の動き", d.into_any_element())
    }

    /// 左のパネル: ccc2 自身の記録（エージェントの起動・送信など）。
    fn log_panel(&self) -> AnyElement {
        let mut d = div().flex().flex_col().gap_1();
        if self.log.is_empty() {
            d = d.child(div().text_color(theme::dim()).child("まだありません"));
        }
        for (t, s) in &self.log {
            d = d.child(
                div()
                    .flex()
                    .gap_2()
                    .text_xs()
                    .child(
                        div()
                            .w(px(64.))
                            .flex_shrink_0()
                            .text_color(theme::muted())
                            .child(ago(*t)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(theme::dim())
                            .child(s.clone()),
                    ),
            );
        }
        side_frame("ccc2 の記録", d.into_any_element())
    }

    fn task_detail(&self, t: &Task, cx: &mut Context<Self>) -> AnyElement {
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
                    .child(
                        div()
                            .text_color(theme::dim())
                            .child(format!("タスク #{id}")),
                    )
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
                            cx.listener(move |this, _, _, cx| this.cancel_task(id, cx)),
                        ))
                    })
                    .when(
                        matches!(t.state, TaskState::Failed | TaskState::Cancelled),
                        |d| {
                            d.child(button(
                                "retry",
                                "やり直す",
                                theme::accent(),
                                cx.listener(move |this, _, _, cx| this.retry_task(id, cx)),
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
            .child(meta_row(
                "Project",
                self.task_project(t)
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
                d.child(meta_row("worktree", short_path(&w)))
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
            });

        if let Some(s) = blocked {
            let msg = s
                .msg
                .clone()
                .unwrap_or_else(|| s.kind.clone().unwrap_or_else(|| "確認".into()));
            let an = agent_name.clone();
            let an2 = agent_name.clone();
            d = d.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme::warn())
                    .bg(rgb(0x2e2614))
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
                                cx.listener(move |this, _, _, _| this.keys(&an, &["enter"])),
                            ))
                            .child(button(
                                "deny",
                                "拒否する",
                                theme::danger(),
                                cx.listener(move |this, _, _, _| this.keys(&an2, &["escape"])),
                            ))
                            .child(button(
                                "peek",
                                "画面を見る",
                                theme::dim(),
                                cx.listener(|this, _, _, cx| {
                                    this.show_screen = true;
                                    cx.notify();
                                }),
                            )),
                    ),
            );
        }

        d = d
            .child(section_title("目的"))
            .child(div().text_color(theme::text()).child(t.goal.clone()));
        if let Some(s) = &t.summary {
            d = d.child(section_title("結果")).child(div().child(s.clone()));
            if let Some(p) = &t.result_path {
                d = d.child(meta_row("詳細", short_path(p)));
            }
        }
        let links = self.links_for_task(id);
        if !links.is_empty() {
            d = d.child(section_title("アカウント連携"));
            for l in links {
                d = d.child(self.link_row(l));
            }
        }
        d = d.child(section_title("やり取り")).child(self.timeline());
        if !t.state.is_finished() {
            d = d
                .child(section_title("担当の Task Agent に指示"))
                .child(div().flex().child(self.instr_input.clone()));
        }

        // エージェントの画面
        if live || agent.as_ref().is_some_and(|a| a.screen.is_some()) {
            let open = self.show_screen;
            let an = agent_name.clone();
            let mut sc = div().flex().flex_col().gap_2().child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(section_title("Task Agent の画面"))
                    .child(div().flex_1())
                    .child(button(
                        "toggle-screen",
                        if open { "閉じる" } else { "開く" },
                        theme::dim(),
                        cx.listener(|this, _, _, cx| {
                            this.show_screen = !this.show_screen;
                            cx.notify();
                        }),
                    )),
            );
            if open {
                let screen = agent
                    .as_ref()
                    .and_then(|a| a.screen.clone())
                    .unwrap_or_default();
                sc = sc
                    .child(screen_box(&screen, 36))
                    .child(key_row(&an, "task", cx));
            }
            d = d.child(sc);
        }
        d.into_any_element()
    }

    fn change_detail(&self, c: &Change, cx: &mut Context<Self>) -> AnyElement {
        let stat = self.diff_stats.get(&c.id).cloned().unwrap_or_default();
        let repo = c.repo.clone();
        let task = c.task_id;
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_color(theme::dim())
                            .child(format!("Change #{}", c.id)),
                    )
                    .child(chip(c.state.label(), theme::accent()))
                    .child(div().flex_1())
                    .child(button(
                        "explorer",
                        "Explorer",
                        theme::dim(),
                        cx.listener(move |this, _, _, cx| this.open_explorer(repo.clone(), cx)),
                    ))
                    .when_some(task, |d, t| {
                        d.child(button(
                            "goto-task",
                            &format!("タスク #{t}"),
                            theme::accent(),
                            cx.listener(move |this, _, _, cx| this.select(Sel::Task(t), cx)),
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
            .when_some(c.conflict.clone(), |d, f| {
                d.child(
                    div()
                        .p_3()
                        .rounded_lg()
                        .border_1()
                        .border_color(theme::danger())
                        .child(format!("統合ツリーで衝突しています: {f}")),
                )
            })
            .child(section_title("変更の量"))
            .child(screen_box(&stat, 30))
            .child(section_title("質問と回答"))
            .child(self.timeline())
            .into_any_element()
    }

    fn bundle_detail(&self, b: &Bundle, cx: &mut Context<Self>) -> AnyElement {
        let id = b.id;
        let proposed = b.state == BundleState::Proposed;
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_color(theme::dim())
                            .child(format!("Bundle #{id}")),
                    )
                    .child(chip(b.state.label(), theme::warn()))
                    .child(div().flex_1())
                    .when(proposed, |d| {
                        d.child(button(
                            "approve",
                            "承認して PR 用ブランチを作る",
                            theme::ok(),
                            cx.listener(move |this, _, _, cx| this.decide_bundle(id, true, cx)),
                        ))
                        .child(button(
                            "reject",
                            "却下",
                            theme::danger(),
                            cx.listener(move |this, _, _, cx| this.decide_bundle(id, false, cx)),
                        ))
                    }),
            )
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(b.title.clone()),
            )
            .child(meta_row("リポジトリ", short_path(&b.repo)))
            .child(meta_row(
                "Change",
                b.change_ids
                    .iter()
                    .map(|i| format!("#{i}"))
                    .collect::<Vec<_>>()
                    .join(" "),
            ))
            .child(meta_row(
                "提案",
                format!(
                    "{}（{}）{}",
                    ago(b.created_at),
                    b.created_by,
                    if b.auto { "・自動" } else { "" }
                ),
            ))
            .when_some(b.branch.clone(), |d, br| d.child(meta_row("ブランチ", br)))
            .when(!b.note.is_empty(), |d| {
                d.child(section_title("説明"))
                    .child(div().child(b.note.clone()))
            })
            .when_some(b.result.clone(), |d, r| {
                d.child(section_title("結果"))
                    .child(div().text_color(theme::dim()).child(r))
            })
            .child(section_title("質問と回答"))
            .child(self.timeline())
            .into_any_element()
    }

    fn timeline(&self) -> AnyElement {
        let mut d = div().flex().flex_col().gap_2();
        if self.thread.is_empty() {
            d = d.child(
                div()
                    .text_xs()
                    .text_color(theme::dim())
                    .child("まだありません"),
            );
        }
        for m in &self.thread {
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

    /// 認証が切れているときの帯。ログイン中はログインの画面とコードの入力欄を出す。
    /// claude の設定に問題があってエージェントを起動できないときの帯。
    fn profile_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let e = self.profile_error.clone()?;
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .mx_4()
                .mt_2()
                .p_3()
                .rounded_lg()
                .border_1()
                .border_color(theme::danger())
                .bg(theme::panel())
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("claude の設定に問題があります"),
                )
                .child(div().flex_1().min_w_0().text_xs().child(e))
                .child(button(
                    "profile-open",
                    "設定を開く",
                    theme::accent(),
                    cx.listener(|this, _, _, cx| this.open_settings(cx)),
                ))
                .into_any_element(),
        )
    }

    fn auth_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let stalled = if self.auth_stalled.is_empty() {
            None
        } else {
            Some(format!(
                "止まっているエージェント: {}（認証が戻ったら続きを促します）",
                self.auth_stalled.join(", ")
            ))
        };
        let frame = || {
            div()
                .flex()
                .flex_col()
                .gap_2()
                .mx_4()
                .mt_2()
                .p_3()
                .rounded_lg()
                .border_1()
                .border_color(theme::warn())
                .bg(theme::panel())
        };
        let el = match &self.auth {
            AuthState::Expired { reason, can_login } => frame()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(if *can_login {
                                    "認証が切れています"
                                } else {
                                    "認証エラー（ログインでは直りません）"
                                }),
                        )
                        .child(div().flex_1().min_w_0().text_xs().child(reason.clone()))
                        .when(*can_login, |d| {
                            d.child(button(
                                "banner-login",
                                "ログイン",
                                theme::accent(),
                                cx.listener(|this, _, _, _| {
                                    let _ = this.tx.send(Cmd::Login);
                                }),
                            ))
                        })
                        .when(!*can_login, |d| {
                            d.child(button(
                                "banner-settings",
                                "設定を開く",
                                theme::accent(),
                                cx.listener(|this, _, _, cx| this.open_settings(cx)),
                            ))
                        })
                        .child(button(
                            "banner-check",
                            "確かめ直す",
                            theme::dim(),
                            cx.listener(|this, _, _, _| {
                                let _ = this.tx.send(Cmd::CheckAuth);
                            }),
                        )),
                )
                .child(div().text_xs().text_color(theme::dim()).child(
                    "認証が戻るまで、新しいエージェントの起動と送信を止めています（送信は溜めておきます）",
                ))
                .when_some(stalled, |d, s| d.child(div().text_xs().text_color(theme::warn()).child(s))),
            AuthState::LoggingIn => {
                let screen = self
                    .agents
                    .get(launch::LOGIN)
                    .and_then(|a| a.screen.clone())
                    .unwrap_or_default();
                frame()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().font_weight(FontWeight::SEMIBOLD).child("ログイン中"))
                            .child(div().flex_1().text_xs().child(
                                "ブラウザでログインしてください。ブラウザが開かないときは、下の画面の URL を開いてください",
                            ))
                            .child(button(
                                "banner-cancel-login",
                                "やめる",
                                theme::dim(),
                                cx.listener(|this, _, _, _| {
                                    let _ = this.tx.send(Cmd::Interrupt {
                                        agent: launch::LOGIN.into(),
                                    });
                                }),
                            )),
                    )
                    .child(div().h(px(150.)).child(screen_box(&screen, 9)))
                    .child(div().flex().child(self.login_input.clone()))
                    .when_some(stalled, |d, s| {
                        d.child(div().text_xs().text_color(theme::warn()).child(s))
                    })
            }
            _ => return None,
        };
        Some(el.into_any_element())
    }

    fn main_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let main = self.agents.get(launch::MAIN).cloned();
        let (label, color) = match &main {
            Some(a) if a.live => match a.status.as_ref().map(|s| s.state.as_str()) {
                Some("working") => ("作業中", theme::accent()),
                Some("blocked") => ("確認待ち", theme::warn()),
                Some("idle") | Some("done") => ("待機中", theme::ok()),
                Some("error") => ("エラー", theme::danger()),
                _ => ("起動中", theme::dim()),
            },
            Some(_) => ("停止", theme::danger()),
            None => ("未起動", theme::dim()),
        };
        let screen = main
            .as_ref()
            .and_then(|a| a.screen.clone())
            .unwrap_or_default();
        let blocked = main
            .as_ref()
            .and_then(|a| a.status.as_ref())
            .filter(|s| s.state == "blocked")
            .cloned();
        let pending_out = self
            .board
            .pending_outbox()
            .map(|o| o.iter().filter(|i| i.target == launch::MAIN).count())
            .unwrap_or(0);
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Main session"),
                    )
                    .child(chip(label, color))
                    .child(focus_chip(self.focus.as_ref()))
                    .when(pending_out > 0, |d| {
                        d.child(chip(&format!("送信待ち {pending_out}"), theme::warn()))
                    })
                    .child(div().flex_1())
                    .child(button(
                        "main-esc",
                        "中断（Esc）",
                        theme::dim(),
                        cx.listener(|this, _, _, _| {
                            let _ = this.tx.send(Cmd::Interrupt {
                                agent: launch::MAIN.into(),
                            });
                        }),
                    ))
                    .child(button(
                        "main-restart",
                        "再起動",
                        theme::dim(),
                        cx.listener(|this, _, _, _| {
                            let _ = this.tx.send(Cmd::RestartMain);
                        }),
                    )),
            )
            .when_some(main.as_ref().and_then(|a| a.info.clone()), |d, i| {
                d.child(
                    div()
                        .px_3()
                        .pb_2()
                        .text_xs()
                        .text_color(theme::dim())
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .child(main_info_line(&i)),
                )
            })
            .when_some(blocked, |d, s| {
                let msg = s.msg.clone().unwrap_or_else(|| "確認".into());
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .mx_3()
                        .mb_2()
                        .p_2()
                        .rounded_md()
                        .border_1()
                        .border_color(theme::warn())
                        .child(div().flex_1().text_xs().child(format!("確認待ち: {msg}")))
                        .child(button(
                            "main-allow",
                            "許可",
                            theme::ok(),
                            cx.listener(|this, _, _, _| this.keys(launch::MAIN, &["enter"])),
                        ))
                        .child(button(
                            "main-deny",
                            "拒否",
                            theme::danger(),
                            cx.listener(|this, _, _, _| this.keys(launch::MAIN, &["escape"])),
                        )),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .mx_3()
                    .pl(px(3.))
                    .rounded_md()
                    .bg(self
                        .focus
                        .as_ref()
                        .map_or(theme::border(), |(p, _)| rgb(p.color)))
                    .child(screen_box(&screen, 80)),
            )
            .child(div().px_3().pt_2().child(key_row(launch::MAIN, "main", cx)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_3()
                    .when_some(self.ask, |d, target| {
                        d.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(chip(
                                    &format!("質問の対象: {}", self.sel_label(target)),
                                    theme::violet(),
                                ))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_xs()
                                        .text_color(theme::dim())
                                        .child("答えはその要素の「やり取り」にも残ります"),
                                )
                                .child(button(
                                    "ask-clear",
                                    "対象を外す",
                                    theme::dim(),
                                    cx.listener(|this, _, _, cx| {
                                        this.ask = None;
                                        cx.notify();
                                    }),
                                )),
                        )
                    })
                    .child(div().flex().child(self.main_input.clone())),
            )
    }

    /// 左端のアイコンの列。押すと左のパネルの中身が切り替わる。
    fn activity_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let item = |icon: &str, label: &str, side: Side, cx: &mut Context<Self>| {
            let active = self.side == side;
            div()
                .id(SharedString::from(format!("side-{label}")))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(2.))
                .w_full()
                .py_2()
                .cursor_pointer()
                .border_l_2()
                .border_color(if active {
                    theme::accent()
                } else {
                    theme::panel()
                })
                .text_color(if active { theme::text() } else { theme::dim() })
                .hover(|d| d.text_color(theme::text()))
                .child(div().text_size(px(18.)).child(icon.to_string()))
                .child(div().text_size(px(10.)).child(label.to_string()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.side = side;
                    cx.notify();
                }))
        };
        div()
            .flex()
            .flex_col()
            .items_center()
            .w(px(52.))
            .flex_shrink_0()
            .pt_1()
            .border_r_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .child(item("💬", "Main", Side::Main, cx))
            .child(item("📋", "動き", Side::Activity, cx))
            .child(item("🧾", "記録", Side::Log, cx))
            .child(item("🔗", "連携", Side::Links, cx))
    }

    /// 右クリックのメニュー。
    fn context_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (sel, at) = self.menu?;
        let entry = |id: &str, label: String| {
            div()
                .id(SharedString::from(id.to_string()))
                .px_3()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .hover(|d| d.bg(theme::card_hover()))
                .child(label)
        };
        Some(
            div()
                .absolute()
                .left(at.x)
                .top(at.y)
                .w(px(320.))
                .p_1()
                .rounded_lg()
                .border_1()
                .border_color(theme::border())
                .bg(theme::panel())
                .shadow_lg()
                .occlude()
                .flex()
                .flex_col()
                .child(
                    div()
                        .px_3()
                        .py_1()
                        .text_xs()
                        .text_color(theme::dim())
                        .child(self.sel_label(sel)),
                )
                .child(
                    entry("menu-ask", "この要素について Main session に質問".into()).on_click(
                        cx.listener(move |this, _, window, cx| this.ask_about(sel, window, cx)),
                    ),
                )
                .map(|d| match sel {
                    Sel::Project(pid) => d
                        .child(
                            entry("menu-open", "ボードを開く".into()).on_click(cx.listener(
                                move |this, _, _, cx| this.set_scope(Scope::Project(pid), cx),
                            )),
                        )
                        .child(entry("menu-edit", "編集".into()).on_click(cx.listener(
                            move |this, _, _, cx| this.open_project_form(Some(pid), cx),
                        ))),
                    _ => d.child(
                        entry("menu-open", "詳細を開く".into()).on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.menu = None;
                                this.select(sel, cx);
                            },
                        )),
                    ),
                })
                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                    this.menu = None;
                    cx.notify();
                }))
                .into_any_element(),
        )
    }
}

impl BoardApp {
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
            ("select", "task") => self.select(Sel::Task(c.parse().unwrap_or(0)), cx),
            ("select", "change") => self.select(Sel::Change(c.parse().unwrap_or(0)), cx),
            ("select", "bundle") => self.select(Sel::Bundle(c.parse().unwrap_or(0)), cx),
            ("screen", _) => self.show_screen = !self.show_screen,
            ("scope", "summary") => self.set_scope(Scope::Summary, cx),
            ("scope", "none") => self.set_scope(Scope::Unassigned, cx),
            ("scope", name) => {
                if let Some(id) = self.projects.iter().find(|p| p.name == name).map(|p| p.id) {
                    self.set_scope(Scope::Project(id), cx)
                }
            }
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
                    ("task", n) => Sel::Task(n),
                    ("project", n) => Sel::Project(n),
                    ("change", n) => Sel::Change(n),
                    ("bundle", n) => Sel::Bundle(n),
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
            ("key", _) => self.keys(b, &[c]),
            ("approve", _) => self.decide_bundle(b.parse().unwrap_or(0), true, cx),
            ("retry", _) => self.retry_task(b.parse().unwrap_or(0), cx),
            ("explorer", _) => self.open_explorer(format!("{b} {c}").trim().to_string(), cx),
            ("settings", _) => self.open_settings(cx),
            (cmd, _) if cmd.starts_with("settings-") => {
                if let Some(h) = cx.global::<workspace::Workspace>().settings {
                    let sub = cmd.trim_start_matches("settings-").to_string();
                    let _ = h.update(cx, |v, _, cx| v.dev_command(&sub, b, cx));
                }
            }
            ("restart-main", _) => {
                let _ = self.tx.send(Cmd::RestartMain);
            }
            ("login", _) => {
                let _ = self.tx.send(Cmd::Login);
            }
            ("login-code", _) => {
                let _ = self.tx.send(Cmd::Send {
                    agent: launch::LOGIN.into(),
                    text: format!("{b} {c}").trim().to_string(),
                });
            }
            _ => eprintln!("ccc2: unknown dev command: {line}"),
        }
        self.tick(cx);
    }
}

impl Render for BoardApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content: AnyElement = match (self.project_form_view(cx), self.view, self.scope) {
            (Some(f), _, _) => f,
            (None, View::Board, Scope::Summary) => self.summary_view(cx).into_any_element(),
            (None, View::Board, _) => self.board_view(cx).into_any_element(),
            (None, View::History, _) => self.history_view(cx).into_any_element(),
            (None, View::Stack, _) => self.stack_view(cx).into_any_element(),
        };
        let center = div()
            .flex()
            .flex_row()
            .size_full()
            .child(self.project_list(cx))
            .child(div().flex_1().min_w_0().h_full().child(content));
        let side: AnyElement = match self.side {
            Side::Main => self.main_panel(cx).into_any_element(),
            Side::Activity => self.activity_panel(cx),
            Side::Log => self.log_panel(),
            Side::Links => self.links_panel(),
        };
        let detail = self.detail(cx).map(|d| {
            let sel = self.sel;
            div()
                .flex()
                .flex_col()
                .w(px(440.))
                .flex_shrink_0()
                .border_l_1()
                .border_color(theme::border())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_4()
                        .py_2()
                        .border_b_1()
                        .border_color(theme::border())
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::dim())
                                .child(self.sel_label(sel)),
                        )
                        .child(div().flex_1())
                        .child(button(
                            "detail-ask",
                            "Main session に質問",
                            theme::violet(),
                            cx.listener(move |this, _, window, cx| this.ask_about(sel, window, cx)),
                        ))
                        .child(button(
                            "detail-close",
                            "閉じる",
                            theme::dim(),
                            cx.listener(|this, _, _, cx| this.select(Sel::None, cx)),
                        )),
                )
                .child(
                    div()
                        .id("detail")
                        .flex_1()
                        .min_h_0()
                        .p_4()
                        .overflow_y_scroll()
                        .child(d),
                )
        });
        let flash = self
            .flash
            .as_ref()
            .filter(|(t, _)| t.elapsed() < Duration::from_secs(4))
            .map(|(_, s)| s.clone());
        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme::bg())
            .text_color(theme::text())
            .text_size(px(13.))
            .child(self.header(cx))
            .children(self.profile_banner(cx))
            .children(self.auth_banner(cx))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h_0()
                    .child(self.activity_bar(cx))
                    .child(
                        div()
                            .w(px(460.))
                            .flex_shrink_0()
                            .border_r_1()
                            .border_color(theme::border())
                            .bg(theme::panel())
                            .child(side),
                    )
                    .child(div().flex_1().min_w_0().child(center))
                    .children(detail),
            )
            .when_some(flash, |d, f| {
                d.child(
                    div()
                        .absolute()
                        .bottom(px(16.))
                        .right(px(16.))
                        .px_3()
                        .py_2()
                        .rounded_md()
                        .bg(theme::card_selected())
                        .border_1()
                        .border_color(theme::accent())
                        .child(f),
                )
            })
            .when(self.accounts_open, |d| d.child(self.accounts_menu(cx)))
            .children(self.context_menu(cx))
    }
}

/// Main session が今どの Project について動いているかの印。
fn focus_chip(focus: Option<&(Project, i64)>) -> AnyElement {
    match focus {
        Some((p, at)) => {
            let c = rgb(p.color);
            let mut bg = c;
            bg.a = 0.18;
            div()
                .flex()
                .items_center()
                .gap_1()
                .flex_shrink_0()
                .px(px(6.))
                .py(px(1.))
                .rounded_md()
                .text_xs()
                .bg(bg)
                .child(div().w(px(7.)).h(px(7.)).rounded_full().bg(c))
                .child(div().text_color(c).child(format!("対象: {}", p.name)))
                .child(div().text_color(theme::muted()).child(ago(*at)))
                .into_any_element()
        }
        None => chip("対象: 未宣言", theme::dim()).into_any_element(),
    }
}

/// 左のパネル（最近の動き・ccc2 の記録）の枠。
fn side_frame(title: &str, body: AnyElement) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .size_full()
        .child(
            div()
                .px_3()
                .py_2()
                .font_weight(FontWeight::SEMIBOLD)
                .child(title.to_string()),
        )
        .child(
            div()
                .id(SharedString::from(format!("side-body-{title}")))
                .flex_1()
                .min_h_0()
                .px_3()
                .pb_3()
                .overflow_y_scroll()
                .child(body),
        )
        .into_any_element()
}

// ---- 部品 ----------------------------------------------------------------

pub(super) fn chip(label: &str, color: Rgba) -> impl IntoElement {
    let mut bg = color;
    bg.a = 0.16;
    div()
        .flex_shrink_0()
        .px(px(6.))
        .py(px(1.))
        .rounded_md()
        .text_xs()
        .bg(bg)
        .text_color(color)
        .child(label.to_string())
}

pub(super) fn section_title(s: &str) -> impl IntoElement {
    div()
        .mt_1()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::dim())
        .child(s.to_string())
}

fn meta_row(label: &str, value: String) -> impl IntoElement {
    div()
        .flex()
        .gap_2()
        .text_xs()
        .child(
            div()
                .w(px(70.))
                .flex_shrink_0()
                .text_color(theme::dim())
                .child(label.to_string()),
        )
        .child(div().flex_1().min_w_0().child(value))
}

pub(super) fn button(
    id: &str,
    label: &str,
    color: Rgba,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let mut bg = color;
    bg.a = 0.14;
    div()
        .id(SharedString::from(id.to_string()))
        .flex_shrink_0()
        .px_2()
        .py(px(3.))
        .rounded_md()
        .text_xs()
        .border_1()
        .border_color(color)
        .text_color(color)
        .cursor_pointer()
        .hover(move |d| d.bg(bg))
        .child(label.to_string())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(on_click)
}

pub(super) fn screen_box(text: &str, lines: usize) -> impl IntoElement {
    let body = tail_lines(text, lines);
    let rows: Vec<AnyElement> = body
        .lines()
        .map(|l| {
            div()
                .h(px(16.))
                .flex_shrink_0()
                .whitespace_nowrap()
                .overflow_hidden()
                .child(l.to_string())
                .into_any_element()
        })
        .collect();
    div()
        .flex()
        .flex_col()
        .justify_end()
        .size_full()
        .min_h(px(60.))
        .p_2()
        .rounded_md()
        .bg(theme::input_bg())
        .border_1()
        .border_color(theme::border())
        .font_family(theme::mono())
        .text_size(px(11.))
        .line_height(px(16.))
        .text_color(theme::dim())
        .overflow_hidden()
        .children(rows)
}

fn key_row(agent: &str, prefix: &str, cx: &mut Context<BoardApp>) -> impl IntoElement {
    let keys: [(&str, &str); 5] = [
        ("↑", "up"),
        ("↓", "down"),
        ("Enter", "enter"),
        ("Esc", "escape"),
        ("Tab", "tab"),
    ];
    let mut row = div().flex().items_center().gap_1().child(
        div()
            .text_xs()
            .text_color(theme::muted())
            .child("画面の操作:"),
    );
    for (label, key) in keys {
        let agent = agent.to_string();
        let key = key.to_string();
        row = row.child(button(
            &format!("{prefix}-key-{label}"),
            label,
            theme::dim(),
            cx.listener(move |this, _, _, _| this.keys(&agent, &[key.as_str()])),
        ));
    }
    row
}

fn agent_activity(agent: Option<&AgentView>, t: &Task) -> Option<String> {
    let a = agent?;
    if !a.live {
        return if t.state.is_finished() {
            None
        } else {
            Some("終了".into())
        };
    }
    let s = a.status.as_ref()?;
    let base = match s.state.as_str() {
        "working" => "作業中",
        "blocked" => "確認待ち",
        "done" | "idle" => "入力待ち",
        "error" => "エラー",
        other => other,
    };
    Some(match &s.msg {
        Some(m) if !m.is_empty() => format!("{base}: {m}"),
        _ => base.to_string(),
    })
}

/// Main session の見出しに出す状態（モデル・コンテキスト量・コスト・利用上限）。
fn main_info_line(i: &crate::statusline::AgentInfo) -> String {
    let mut s = i.summary();
    if let Some(b) = &i.branch {
        s.push_str(&format!(" · {b}"));
    }
    if let Some(p) = i.limit_5h_pct {
        s.push_str(&format!(" · 5 時間枠 {p:.0}%"));
    }
    s
}

fn auth_color(a: &AuthState) -> Rgba {
    match a {
        AuthState::Ok { .. } | AuthState::External { .. } => theme::ok(),
        AuthState::Expired { .. } | AuthState::Failed(_) => theme::danger(),
        AuthState::LoggingIn | AuthState::Unknown => theme::warn(),
    }
}

fn first_line(s: &str) -> String {
    let l = s.lines().next().unwrap_or("");
    if l.chars().count() > 60 {
        format!("{}…", l.chars().take(60).collect::<String>())
    } else {
        l.to_string()
    }
}

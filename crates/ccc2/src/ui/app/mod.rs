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

mod answer;
mod board;
mod changes;
mod chat;
mod clear_recall;
mod detail;
mod dev;
mod header;
mod layout;
mod links;
mod pending;
mod project_explorer;
mod projects;
mod quote;
mod ref_links;
mod review;
mod side;
mod stack_filter;
mod text_select;
mod tui;

use super::components::{
    Flash, button, chip, menu_item, menu_panel, menu_title, notice_text, screen_box, section_title,
    toast,
};
use super::text_input::{Submitted, TextInput, input, multiline_input};
use super::workspace;
use super::{ago, kind_color, short_path, state_color, task_color, theme};
use crate::auth::AuthState;
use crate::config::{Account, Paths};
use crate::launch;
use crate::msg::{CccMsg, human_msg};
use crate::orchestrator::{AgentView, Cmd, RtState, SharedRef, stop};
use crate::stack::{self, RepoStack};
use ccc2_board::*;
use gpui::{
    AnyElement, Context, Entity, Focusable, FontWeight, IntoElement, MouseButton, MouseDownEvent,
    Pixels, Point, Rgba, ScrollHandle, SharedString, Subscription, Window, div, prelude::*, px,
    rgb,
};

use std::collections::{HashMap, HashSet};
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
    Epic(i64),
    /// Epic の中の Task（Epic の番号, 連番）
    Task(i64, i64),
    Change(i64),
    Bundle(i64),
    Project(i64),
}

impl Sel {
    fn reference(self) -> Option<String> {
        match self {
            Sel::None => None,
            Sel::Epic(id) => Some(format!("epic:{id}")),
            Sel::Task(e, n) => Some(format!("task:{e}.{n}")),
            Sel::Change(id) => Some(format!("change:{id}")),
            Sel::Bundle(id) => Some(format!("bundle:{id}")),
            Sel::Project(id) => Some(format!("project:{id}")),
        }
    }
}

/// ボードに出す範囲。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// Project ごとの動いている Epic
    Summary,
    Project(i64),
    /// Project に属さない Epic （Project を入れる前に作ったもの）
    Unassigned,
}

impl Scope {
    /// この範囲のボードに出す Epic か。
    fn includes(self, t: &Epic) -> bool {
        match self {
            Scope::Summary => true,
            Scope::Project(id) => t.project_id == Some(id),
            Scope::Unassigned => t.project_id.is_none(),
        }
    }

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
    /// 取り込み済みの Epic のブランチと worktree を自動で片付ける（既定は入れる）
    auto_cleanup: bool,
}

/// 左のパネルに出すもの。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Main,
    /// Epic Agent に直接話す（その Epic Agent の画面と入力欄）
    Agent(i64),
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
    /// 前に読んだ Project の番号（増えたものを知らせるため。最初に読むまでは None）
    known_projects: Option<HashSet<i64>>,
    stack_rev: u64,
    last_reload: Instant,
    epics: Vec<Epic>,
    projects: Vec<Project>,
    /// Main session が今どの Project について動いているか（と、その時刻）
    focus: Option<(Project, i64)>,
    scope: Scope,
    project_form: Option<ProjectForm>,
    pf_name: Entity<TextInput>,
    pf_host: Entity<TextInput>,
    pf_dir: Entity<TextInput>,
    pf_shared: Entity<TextInput>,
    pf_copied: Entity<TextInput>,
    pf_cleanup: Entity<TextInput>,
    /// Project の追加の指示（Markdown。Epic Agent に渡す）
    pf_instructions: Entity<TextInput>,
    /// Project の欄のスクロール（見出しとボタンの並びの間の、欄の部分）
    pf_scroll: ScrollHandle,
    recent: Vec<Message>,
    /// このアカウントが関わる、アカウントをまたぐ連携
    links: Vec<Link>,
    /// Main session への送信待ちの数（描画のたびに DB を読まないよう reload で数える）
    main_outbox: usize,
    /// まだ送っていない送信待ち（宛先ごとに古い順）
    outbox: HashMap<String, Vec<ccc2_board::OutboxItem>>,
    /// 人間が止めている宛先と、止めた時刻（orchestrator/stop.rs）
    held: HashMap<String, i64>,
    /// 「全文を見る」で広げている知らせ（部品の id → 広げたときの文。文が変わったら省いた表示に戻す）
    notice_open: HashMap<String, String>,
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
    /// Epic Agent に直接話すときの、対象の Task（あれば）
    agent_task: Option<i64>,
    agent_input: Entity<TextInput>,
    /// Epic の中の作業（Epic の番号ごと）
    subtasks: HashMap<i64, Vec<Task>>,
    /// ボードで Task の一覧を開いている Epic
    expanded: HashSet<i64>,
    /// Epic の完了条件（Epic の番号ごと）
    criteria: HashMap<i64, Vec<Criterion>>,
    /// Epic ごとの利用量の合計
    usage: HashMap<i64, UsageTotal>,
    /// 選んだ Epic の成果物と、起動ごとの利用量
    sel_artifacts: Vec<Artifact>,
    sel_runs: Vec<UsageRun>,
    /// まだ答えていないレビュー依頼（Epic の番号ごと）と、選んだ Epic のレビュー依頼（新しい順）
    open_reviews: HashMap<i64, Vec<Review>>,
    sel_reviews: Vec<Review>,
    /// 文の中の番号のリンクにしてよいもの（ref_links.rs）
    refs: ref_links::RefIndex,
    /// レビューの結果に添えるコメント
    review_input: Entity<TextInput>,
    /// web のレビューの URL に、つながるか（確かめた時刻と結果）
    reachable: HashMap<String, (Instant, bool)>,
    /// やり取りを、人間が関わったものだけに絞る
    human_only: bool,
    reopen_input: Entity<TextInput>,
    /// 失敗・中止した Epic をやり直す理由と追加の指示（任意）
    retry_input: Entity<TextInput>,
    /// Change を取り下げる理由
    drop_input: Entity<TextInput>,
    /// 取り下げの欄を開いている Change（と、確認を待っている理由）
    drop_form: Option<(i64, Option<String>)>,
    /// 変更スタックの画面のチェックボックスで選んでいる Change（選んだ順。同じリポジトリのものだけ）
    picked: Vec<i64>,
    /// 変更スタックの画面の、状態による絞り込み（保存しない。開くたびに積み上げ中だけ）
    stack_filter: stack_filter::StackFilter,
    /// 変更スタックの画面を、この Project で絞り込む（ボードの未取り込みのマークから開いたとき。保存しない）
    stack_project: Option<i64>,
    /// Project ごとの未取り込みの Change の数（変更スタックを読み直すたびに数え直す）
    pending: HashMap<i64, pending::Pending>,
    /// 選んだ Change から Bundle を作る欄を開いているか、と選んでいる mode
    bundle_form: Option<BundleMode>,
    /// 選んだ Change から作る Bundle のタイトル
    bundle_title: Entity<TextInput>,
    /// 詳細の欄のスクロール（画面確認の命令で下まで送るため）
    detail_scroll: ScrollHandle,
    /// アカウントの保存場所（中継の状態・配信の socket）
    paths_dir: std::path::PathBuf,
    /// 会話の履歴（開けなければ会話の画面は履歴なし）
    chat: Option<ChatStore>,
    chat_agent: Option<String>,
    chat_rev: u64,
    chat_msgs: Vec<ChatMessage>,
    /// Main session の会話の、claude の応答ごとの話題（Project と Epic のラベル。ccc2_board::topic）
    chat_topics: HashMap<i64, ccc2_board::topic::ReplyTopic>,
    chat_sig: (usize, i64, usize, bool),
    chat_scroll: ScrollHandle,
    /// 会話の欄を最下段へ追いかけるか（人間が上へスクロールしている間は止める。chat.rs の ChatFollow）
    chat_follow: chat::ChatFollow,
    /// 会話の欄で選んでいる文字（マウスで選んで ⌘C でコピー）
    chat_select: crate::ui::selectable::Selection,
    chat_focus: gpui::FocusHandle,
    /// 右の詳細の欄で選んでいる文字（マウスで選んで ⌘C・右クリックでコピー。text_select.rs）
    detail_select: crate::ui::selectable::Selection,
    detail_focus: gpui::FocusHandle,
    /// 左のパネルの「最近の動き」「ccc2 の記録」「アカウント連携」で選んでいる文字と、
    /// それを描いた左のパネル（切り替えたら選択を消す）
    side_select: crate::ui::selectable::Selection,
    side_focus: gpui::FocusHandle,
    side_select_for: Option<Side>,
    /// 文字を選べる欄を押す前にフォーカスがあったもの（入力欄が押されたかを見分ける）
    focus_before_press: Option<gpui::FocusHandle>,
    /// 文字の右クリックのメニュー（どの欄か・位置）
    text_menu: Option<(text_select::TextArea, Point<Pixels>)>,
    /// 会話の欄で開いている「システム」の知らせ（折りたたみの鍵。初めはどれも閉じている）
    chat_open: std::collections::HashSet<i64>,
    /// 書いている途中の返答の受け取り
    streams: crate::ui::stream::Streams,
    preview: crate::ui::stream::Preview,
    /// 確認・質問で止まっている claude ごとの、ボタンで答える欄
    prompts: HashMap<String, answer::PromptView>,
    /// 左右のパネルの幅と、左のパネルの最小化（保存する）
    layout: layout::Layout,
    /// 左のパネルで、会話の代わりに TUI の画面を出す
    show_tui: bool,
    /// TUI の画面のキーの受け口（フォーカスと日本語入力。tui.rs）
    term: Entity<tui::TermKeys>,
    /// TUI の画面にフォーカスがあるか（描くときに確かめる）
    tui_focused: bool,
    /// ウィンドウの高さ（描くたびに求め直す。質問の欄の高さの上限に使う）
    win_h: f32,
    /// TUI の画面で選んでいる文字（⌘C でコピー）と、スクロール
    tui_select: crate::ui::selectable::Selection,
    tui_scroll: ScrollHandle,
    /// TUI の画面を開いて下の端へ送ったエージェント（開いた・切り替えたときに一度だけ送る）
    tui_opened: Option<String>,
    ticks: u64,
    accounts_open: bool,
    /// テーマのメニューを開いている
    theme_open: bool,
    /// Project の「Explorer」ボタンで開く Explorer（project_explorer.rs）
    project_explorer: Option<gpui::WindowHandle<super::explorer::Explorer>>,
    /// Main の欄のメニュー（☰）を開いているか
    main_menu_open: bool,
    /// 「直近の会話の記憶を消す」の確認の窓を開いているか（clear_recall.rs）
    clear_recall_open: bool,
    clear_recall_focus: gpui::FocusHandle,
    instr_input: Entity<TextInput>,
    main_input: Entity<TextInput>,
    login_input: Entity<TextInput>,
    auth: AuthState,
    auth_stalled: Vec<String>,
    profile_error: Option<String>,
    last_read: HashMap<String, Instant>,
    flash: Flash,
    _subs: Vec<Subscription>,
}

impl BoardApp {
    pub fn new(
        account: Account,
        paths: Paths,
        board: Board,
        shared: SharedRef,
        tx: Sender<Cmd>,
        cx: &mut Context<Self>,
    ) -> Self {
        let instr_input = cx.new(|cx| {
            // 会話の入力欄は、長い文でもウィンドウの高さの半分まで広げる（超えたら欄の中でスクロール）
            TextInput::new(
                cx,
                "担当の Epic Agent に指示する…（Shift+Enter で送信・Enter で改行）",
            )
            .multiline()
            .max_height_of_window(0.5)
        });
        let main_input = cx.new(|cx| {
            // 会話の入力欄は、長い文でもウィンドウの高さの半分まで広げる（超えたら欄の中でスクロール）
            TextInput::new(
                cx,
                "Main session に話しかける（Shift+Enter で送信・Enter で改行）",
            )
            .multiline()
            .max_height_of_window(0.5)
        });
        let agent_input = cx.new(|cx| {
            // 会話の入力欄は、長い文でもウィンドウの高さの半分まで広げる（超えたら欄の中でスクロール）
            TextInput::new(
                cx,
                "Epic Agent に直接話しかける（Shift+Enter で送信・Enter で改行）",
            )
            .multiline()
            .max_height_of_window(0.5)
        });
        let login_input = input(cx, "コードを求められたら、ここに貼り付けて Enter");
        let reopen_input = multiline_input(
            cx,
            "開き直す理由と、続けてやること（Shift+Enter で開き直す）",
        );
        let retry_input = multiline_input(
            cx,
            "やり直す理由と追加の指示（任意。Shift+Enter でやり直す）",
        );
        let drop_input = multiline_input(
            cx,
            "取り下げる理由（例: Change #5 で同じ内容が取り込み済み。Shift+Enter で確認へ）",
        );
        let bundle_title = input(cx, "Bundle のタイトル（例: 変更スタックの見直し）");
        let review_input = multiline_input(
            cx,
            "レビューのコメント（Shift+Enter で「直してほしい」として送る）",
        );
        let pf_name = input(cx, "名前（例: web）。「web の #11」のように呼ぶ");
        let pf_host = input(cx, "接続先（~/.ssh/config の Host 名）。空ならローカル");
        let pf_dir = input(cx, "ディレクトリ（絶対パス）");
        // 1 行に 1 つ（Shift+Enter で改行）。Enter は保存
        let pf_shared = multiline_input(
            cx,
            "例: data（1 行に 1 つ。Enter で改行・Shift+Enter で保存）",
        );
        let pf_copied = multiline_input(
            cx,
            "例: .env（1 行に 1 つ。Enter で改行・Shift+Enter で保存）",
        );
        let pf_cleanup = multiline_input(
            cx,
            "例: target/（1 行に 1 つ。Enter で改行・Shift+Enter で保存）",
        );
        let pf_instructions = cx.new(|cx| {
            TextInput::new(
                cx,
                "例: - 作業の決まりは CLAUDE_CONDUCT.md に書く（Markdown。Enter で改行・Shift+Enter で保存）",
            )
            .multiline()
            .max_rows(10)
        });
        let tui_scroll = ScrollHandle::new();
        let term = cx.new(|cx| tui::TermKeys::new(shared.clone(), tui_scroll.clone(), cx));
        let mut subs = vec![];
        for i in [
            &pf_name,
            &pf_host,
            &pf_dir,
            &pf_shared,
            &pf_copied,
            &pf_cleanup,
            &pf_instructions,
        ] {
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
            cx.subscribe(&agent_input, |this, _, ev: &Submitted, cx| {
                this.submit_agent(ev.0.clone(), cx)
            }),
            cx.subscribe(&review_input, |this, _, ev: &Submitted, cx| {
                this.submit_review_comment(ev.0.clone(), cx)
            }),
            cx.subscribe(&drop_input, |this, _, ev: &Submitted, cx| {
                if let Sel::Change(id) = this.sel {
                    this.ask_drop(id, ev.0.clone(), cx)
                }
            }),
            cx.subscribe(&bundle_title, |this, _, _: &Submitted, cx| {
                this.create_bundle_from_picked(cx)
            }),
            cx.subscribe(&retry_input, |this, _, ev: &Submitted, cx| {
                if let Sel::Epic(id) = this.sel {
                    this.retry_epic(id, ev.0.clone(), cx)
                }
            }),
            cx.subscribe(&reopen_input, |this, _, ev: &Submitted, cx| {
                if let Sel::Epic(id) = this.sel
                    && !ev.0.trim().is_empty()
                {
                    this.reopen_epic(id, ev.0.clone(), cx)
                }
            }),
        ]);
        // 定期的に読み直す（会話の画面は 100ms ごと、ほかは 500ms ごと）
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let r = this.update(cx, |v, cx| {
                    v.ticks += 1;
                    if v.ticks.is_multiple_of(5) {
                        v.tick(cx);
                    }
                    v.chat_tick(cx);
                    v.tui_tick(cx);
                });
                if r.is_err() {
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
            known_projects: None,
            stack_rev: u64::MAX,
            last_reload: Instant::now(),
            epics: vec![],
            projects: vec![],
            focus: None,
            scope: Scope::Summary,
            project_form: None,
            pf_name,
            pf_host,
            pf_dir,
            pf_shared,
            pf_copied,
            pf_cleanup,
            pf_instructions,
            pf_scroll: ScrollHandle::new(),
            recent: vec![],
            links: vec![],
            main_outbox: 0,
            outbox: HashMap::new(),
            held: HashMap::new(),
            notice_open: HashMap::new(),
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
            agent_task: None,
            agent_input,
            subtasks: HashMap::new(),
            expanded: HashSet::new(),
            criteria: HashMap::new(),
            usage: HashMap::new(),
            sel_artifacts: vec![],
            sel_runs: vec![],
            open_reviews: HashMap::new(),
            sel_reviews: vec![],
            refs: Default::default(),
            review_input,
            reachable: HashMap::new(),
            human_only: false,
            reopen_input,
            retry_input,
            drop_input,
            drop_form: None,
            picked: vec![],
            stack_filter: Default::default(),
            stack_project: None,
            pending: HashMap::new(),
            bundle_form: None,
            bundle_title,
            detail_scroll: ScrollHandle::new(),
            paths_dir: paths.dir.clone(),
            chat: ChatStore::open(&paths.chat_db()).ok(),
            chat_agent: None,
            chat_rev: u64::MAX,
            chat_msgs: vec![],
            chat_topics: HashMap::new(),
            chat_sig: (0, 0, 0, false),
            chat_scroll: ScrollHandle::new(),
            chat_follow: Default::default(),
            chat_select: Default::default(),
            chat_focus: cx.focus_handle(),
            detail_select: Default::default(),
            detail_focus: cx.focus_handle(),
            side_select: Default::default(),
            side_focus: cx.focus_handle(),
            side_select_for: None,
            focus_before_press: None,
            text_menu: None,
            chat_open: Default::default(),
            streams: crate::ui::stream::Streams::new(paths.dir.clone()),
            preview: Default::default(),
            prompts: HashMap::new(),
            layout: layout::Layout::load(paths.ui_state()),
            show_tui: false,
            term,
            tui_focused: false,
            win_h: 800.,
            tui_select: Default::default(),
            tui_scroll,
            tui_opened: None,
            ticks: 0,
            accounts_open: false,
            theme_open: false,
            project_explorer: None,
            main_menu_open: false,
            clear_recall_open: false,
            clear_recall_focus: cx.focus_handle(),
            instr_input,
            main_input,
            login_input,
            auth: AuthState::Unknown,
            auth_stalled: vec![],
            profile_error: None,
            last_read: HashMap::new(),
            flash: Flash::default(),
            _subs: subs,
        };
        app.reload();
        app
    }

    // ---- データ ----------------------------------------------------------

    fn reload(&mut self) {
        self.epics = self.board.list_epics().unwrap_or_default();
        self.subtasks = HashMap::new();
        for t in self.board.all_tasks().unwrap_or_default() {
            self.subtasks.entry(t.epic_id).or_default().push(t);
        }
        self.criteria = HashMap::new();
        for c in self.board.all_criteria().unwrap_or_default() {
            self.criteria.entry(c.epic_id).or_default().push(c);
        }
        self.usage = self.board.usage_by_epic().unwrap_or_default();
        self.open_reviews = HashMap::new();
        for r in self.board.open_reviews().unwrap_or_default() {
            self.open_reviews.entry(r.epic_id).or_default().push(r);
        }
        self.projects = self.board.list_projects().unwrap_or_default();
        // Main session が（人間の依頼で）作った Project が増えたら知らせる（起動したときの一覧は知らせない）
        let ids: HashSet<i64> = self.projects.iter().map(|p| p.id).collect();
        if let Some(known) = &self.known_projects {
            let made: Vec<String> = self
                .projects
                .iter()
                .filter(|p| p.by_main() && !known.contains(&p.id))
                .map(|p| format!("「{}」", p.name))
                .collect();
            if !made.is_empty() {
                self.flash(format!(
                    "Main session が Project{}を作りました",
                    made.join("")
                ));
            }
        }
        self.known_projects = Some(ids);
        self.focus = self.board.main_focus().ok().flatten();
        if let Scope::Project(id) = self.scope
            && !self.projects.iter().any(|p| p.id == id)
        {
            self.scope = Scope::Summary;
        }
        self.recent = self.board.recent_messages(60).unwrap_or_default();
        self.outbox = HashMap::new();
        for i in self.board.pending_outbox().unwrap_or_default() {
            self.outbox.entry(i.target.clone()).or_default().push(i);
        }
        self.main_outbox = self.outbox.get(launch::MAIN).map_or(0, Vec::len);
        self.held = self.board.held_agents().unwrap_or_default();
        self.links = Exchange::open(&crate::config::root().join("exchange.db"))
            .and_then(|x| x.for_account(&self.account.id))
            .unwrap_or_default();
        self.stacks = stack::overview(&self.board);
        self.pending = pending::by_project(&self.stacks, &self.epics, &self.projects);
        self.refs = ref_links::RefIndex::build(
            &self.epics,
            &self.subtasks,
            &self.board.all_reviews().unwrap_or_default(),
            &self.stacks,
        );
        if let Some(pid) = self.stack_project
            && !self.projects.iter().any(|p| p.id == pid)
        {
            self.stack_project = None;
        }
        // 選んでいた Change が Bundle にできない状態になったら（取り込み・取り下げ）、選択から外す
        let stacks = &self.stacks;
        self.picked.retain(|id| {
            stacks
                .iter()
                .flat_map(|rs| rs.changes.iter())
                .any(|c| c.id == *id && c.state.unbundlable_reason().is_none())
        });
        if self.picked.is_empty() {
            self.bundle_form = None;
        }
        self.reload_thread();
        self.last_reload = Instant::now();
    }

    fn reload_thread(&mut self) {
        (self.sel_artifacts, self.sel_runs) = match self.sel {
            Sel::Epic(id) | Sel::Task(id, _) => (
                self.board.list_artifacts(id).unwrap_or_default(),
                self.board.runs_for_epic(id).unwrap_or_default(),
            ),
            _ => (vec![], vec![]),
        };
        self.sel_reviews = match self.sel {
            Sel::Epic(id) | Sel::Task(id, _) => self.board.list_reviews(id).unwrap_or_default(),
            _ => vec![],
        };
        self.thread = match self.sel {
            Sel::None => vec![],
            Sel::Epic(id) | Sel::Task(id, _) => {
                self.board.messages_for_epic(id).unwrap_or_default()
            }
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
        self.probe_reviews();
        self.runtime = rt;
        self.agents = agents;
        self.log = log;
        // 起動中にレベルが書き換えられて戻したときは知らせる
        for (n, m) in crate::levels::alerts_after(self.level_alert_seen) {
            self.level_alert_seen = n;
            self.flash(m.clone());
            self.shared.lock().unwrap().log(m);
        }
        // 画面の読み直しを頼む: Main は常に、選んだ Epic は画面を開いているときだけ
        self.request_read(launch::MAIN, Duration::from_millis(1000));
        self.sync_prompts(cx);
        if self.auth == AuthState::LoggingIn {
            self.request_read(launch::LOGIN, Duration::from_millis(1000));
        }
        if let Side::Agent(id) = self.side {
            self.request_read(&format!("epic-{id}"), Duration::from_millis(1000));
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

    fn epic(&self, id: i64) -> Option<&Epic> {
        self.epics.iter().find(|t| t.id == id)
    }

    fn project(&self, id: i64) -> Option<&Project> {
        self.projects.iter().find(|p| p.id == id)
    }

    fn epic_project(&self, t: &Epic) -> Option<&Project> {
        t.project_id.and_then(|p| self.project(p))
    }

    /// 画面に出す要素の名前（質問の対象など）。
    fn sel_label(&self, sel: Sel) -> String {
        let with_project =
            |id: i64, s: String| match self.epic(id).and_then(|t| self.epic_project(t)) {
                Some(p) => format!("{} の {s}", p.name),
                None => s,
            };
        match sel {
            Sel::None => "全体".to_string(),
            Sel::Epic(id) => with_project(id, format!("Epic #{id}")),
            Sel::Task(e, n) => with_project(e, format!("Task #{e}.{n}")),
            Sel::Change(id) => format!("Change #{id}"),
            Sel::Bundle(id) => format!("Bundle #{id}"),
            Sel::Project(id) => match self.project(id) {
                Some(p) => format!("Project {}", p.name),
                None => format!("Project #{id}"),
            },
        }
    }

    /// 今の範囲に入る Epic。
    fn in_scope(&self, t: &Epic) -> bool {
        self.scope.includes(t)
    }

    fn set_scope(&mut self, scope: Scope, cx: &mut Context<Self>) {
        self.scope = scope;
        self.project_form = None;
        self.menu = None;
        cx.notify();
    }

    // ---- Project ---------------------------------------------------------

    /// ボードの Epic の行の下に、Task の一覧を開く・閉じる。
    fn toggle_expanded(&mut self, id: i64, cx: &mut Context<Self>) {
        if !self.expanded.remove(&id) {
            self.expanded.insert(id);
        }
        cx.notify();
    }

    fn select(&mut self, sel: Sel, cx: &mut Context<Self>) {
        if sel != self.sel {
            self.detail_select.clear();
        }
        self.sel = sel;
        self.menu = None;
        self.text_menu = None;
        // 詳細のある要素を選んだら右のサイドバーの詳細を自動で開き、閉じたら選ぶ前の状態に戻す
        match sel {
            Sel::None => self.layout.end_detail(),
            Sel::Project(_) => {}
            _ => self.layout.show_detail(),
        }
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

    /// Epic Agent に直接話す（左のパネルをその Epic Agent の画面にする）。`task` はその中の Task の連番。
    fn talk_to_agent(
        &mut self,
        epic_id: i64,
        task: Option<i64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.menu = None;
        self.side = Side::Agent(epic_id);
        self.agent_task = task;
        if self.sel != Sel::Epic(epic_id) {
            self.select(Sel::Epic(epic_id), cx);
        }
        let fh = self.agent_input.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
        cx.notify();
    }

    /// Epic Agent に直接話しかける（Task Board の記録にも残す）。
    fn submit_agent(&mut self, text: String, cx: &mut Context<Self>) {
        let Side::Agent(id) = self.side else { return };
        let Some(e) = self.epic(id).cloned() else {
            return;
        };
        let task = self
            .agent_task
            .and_then(|n| self.subtasks.get(&id)?.iter().find(|t| t.seq == n).cloned());
        let about = task
            .as_ref()
            .map(|t| format!("（Task {}「{}」について）", t.label(), t.title))
            .unwrap_or_default();
        self.release_on_send(&e.agent_name());
        let _ = self.board.add_message(&NewMessage {
            reference: task
                .as_ref()
                .map(|t| format!("task:{}.{}", t.epic_id, t.seq)),
            ..human_msg(Some(id), MessageKind::Instruction, format!("{about}{text}"))
        });
        match self
            .board
            .enqueue(&e.agent_name(), &format!("{about}{text}"))
        {
            Ok(_) => self.flash(format!("Epic #{id} の Epic Agent に送りました")),
            Err(err) => self.flash(format!("送れませんでした: {err}")),
        }
        self.agent_task = None;
        self.reload();
        cx.notify();
    }

    /// 右クリックのメニューを開く。
    fn open_menu(&mut self, sel: Sel, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.menu = Some((sel, at));
        cx.notify();
    }

    fn flash(&mut self, s: impl Into<String>) {
        self.flash.set(s);
    }

    // ---- 操作 ------------------------------------------------------------

    /// 要素についての質問を Main session に送る（答えは要素の「やり取り」にも残る）。
    fn submit_question(&mut self, target: Sel, text: String) {
        let epic_id = match target {
            Sel::Epic(id) | Sel::Task(id, _) => Some(id),
            Sel::Change(id) => self.board.get_change(id).ok().and_then(|c| c.epic_id),
            _ => None,
        };
        let res = self.board.add_message(&NewMessage {
            reference: target.reference(),
            ..human_msg(epic_id, MessageKind::Question, text).notify(true)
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
        let Sel::Epic(id) = self.sel else { return };
        let Some(t) = self.epic(id).cloned() else {
            return;
        };
        if t.state.is_finished() {
            return;
        }
        self.release_on_send(&t.agent_name());
        let sent = self
            .board
            .add_message(&human_msg(Some(id), MessageKind::Instruction, text.clone()))
            .and_then(|_| {
                self.board
                    .enqueue(&t.agent_name(), &format!("[ccc] 人間からの指示: {text}"))
            });
        match sent {
            Ok(_) => self.flash(format!("Epic #{id} の Epic Agent に指示を送りました")),
            Err(e) => self.flash(format!(
                "Epic #{id} の Epic Agent に指示を送れませんでした: {e}"
            )),
        }
        self.reload();
        cx.notify();
    }

    fn submit_main(&mut self, text: String, cx: &mut Context<Self>) {
        if let Some(target) = self.ask.take() {
            self.submit_question(target, text);
            cx.notify();
            return;
        }
        self.release_on_send(launch::MAIN);
        match self.board.enqueue(launch::MAIN, &text) {
            Ok(_) => self.flash("Main session に送りました"),
            Err(e) => self.flash(format!("送れませんでした: {e}")),
        }
        cx.notify();
    }

    /// 人間が入力欄から次の指示を送るときは、止めた状態を解く（保留していた指示も順に送る）。
    fn release_on_send(&mut self, agent: &str) {
        if self.held.contains_key(agent) {
            let _ = stop::release(&self.board, agent, "人間が次の指示を送った");
            self.held.remove(agent);
        }
    }

    /// 作業中のエージェントを途中で止める（Esc。会話と Epic は続く。orchestrator/stop.rs）。
    fn stop_agent(&mut self, agent: &str, cx: &mut Context<Self>) {
        let _ = self.tx.send(Cmd::Stop {
            agent: agent.into(),
        });
        self.flash(format!(
            "{} を止めます（次の指示を送るまで、送信待ちは保留します）",
            stop::agent_label(agent)
        ));
        cx.notify();
    }

    /// 止めた状態を解く（保留していた送信待ちを送る）。
    fn release_agent(&mut self, agent: &str, cx: &mut Context<Self>) {
        match stop::release(&self.board, agent, "人間が「止めた状態を解く」を押した")
        {
            Ok(_) => self.flash(format!(
                "{} を止めた状態を解きました",
                stop::agent_label(agent)
            )),
            Err(e) => self.flash(format!("解けませんでした: {e}")),
        }
        self.reload();
        cx.notify();
    }

    /// まだ送っていない指示を取り消す。
    fn cancel_outbox(&mut self, id: i64, cx: &mut Context<Self>) {
        match stop::cancel(&self.board, id) {
            Ok(Some(_)) => self.flash("送信待ちの指示を取り消しました"),
            Ok(None) => self.flash("もう送った後なので取り消せませんでした"),
            Err(e) => self.flash(format!("取り消せませんでした: {e}")),
        }
        self.reload();
        cx.notify();
    }

    fn keys(&mut self, agent: &str, keys: &[&str]) {
        let _ = self.tx.send(Cmd::Keys {
            agent: agent.into(),
            keys: keys.iter().map(|s| s.to_string()).collect(),
        });
    }

    /// Epic の優先度を変える（人間の判断として記録する）。
    fn set_priority(&mut self, id: i64, p: Priority, cx: &mut Context<Self>) {
        self.menu = None;
        if self.board.set_epic_priority(id, p).is_ok() {
            let _ = self.board.add_message(&human_msg(
                Some(id),
                MessageKind::Judgment,
                format!("人間が優先度を{}にしました。", p.label()),
            ));
            self.flash(format!("Epic #{id} の優先度を{}にしました", p.label()));
        }
        self.reload();
        cx.notify();
    }

    /// 手動の Epic を作る（Main session を通さない。Main session には作ったことを知らせる）。
    /// ccc2 がすぐに Epic Agent を起動するので、左の欄をその Epic Agent に切り替えて話せるようにする。
    fn create_manual_epic(&mut self, project_id: i64, cx: &mut Context<Self>) {
        match self.board.create_manual_epic(project_id) {
            Ok(e) => {
                self.side = Side::Agent(e.id);
                self.agent_task = None;
                self.flash(format!(
                    "手動の Epic #{} を作りました。Epic Agent が起動したら、左の欄で話しかけてください",
                    e.id
                ));
            }
            Err(e) => self.flash(format!("手動の Epic を作れません: {e}")),
        }
        self.reload();
        cx.notify();
    }

    /// 完了した Epic を開き直す（人間の判断。Main session にも知らせる）。
    fn reopen_epic(&mut self, id: i64, reason: String, cx: &mut Context<Self>) {
        match self.board.reopen_epic_by(id, "human", &reason) {
            Ok(_) => self.flash(format!("Epic #{id} を開き直しました")),
            Err(e) => self.flash(format!("開き直せません: {e}")),
        }
        self.reload();
        cx.notify();
    }

    fn cancel_epic(&mut self, id: i64, cx: &mut Context<Self>) {
        let done = self
            .board
            .set_epic_state(id, EpicState::Cancelled)
            .and_then(|_| {
                self.board.add_message(
                    &human_msg(Some(id), MessageKind::Judgment, "人間が中止しました。")
                        .notify(true),
                )
            });
        if let Err(e) = done {
            self.flash(format!("Epic #{id} を中止できませんでした: {e}"));
        }
        self.reload();
        cx.notify();
    }

    /// 失敗・中止した Epic をやり直す（人間の判断。理由・追加の指示は任意。Main session にも知らせる）。
    /// 同じ worktree のまま待機に戻し、起こし直した Epic Agent はまず止まった箇所を調べる。
    fn retry_epic(&mut self, id: i64, reason: String, cx: &mut Context<Self>) {
        match self.board.retry_epic_by(id, "human", &reason) {
            Ok(_) => {
                self.retry_input.update(cx, |i, cx| i.clear(cx));
                self.flash(format!("Epic #{id} をやり直します"));
            }
            Err(e) => self.flash(format!("やり直せません: {e}")),
        }
        self.reload();
        cx.notify();
    }

    /// 終わった Epic の worktree を片付けるよう頼む（コミットされていないファイルが残っていても消す）。
    fn cleanup_worktree(&mut self, id: i64, cx: &mut Context<Self>) {
        match self.board.set_cleanup_requested(id, true) {
            Ok(_) => self.flash(format!("Epic #{id} の worktree を片付けます")),
            Err(e) => self.flash(format!(
                "Epic #{id} の worktree の片付けを頼めませんでした: {e}"
            )),
        }
        cx.notify();
    }

    /// Change の取り下げの欄を開く・閉じる。
    fn toggle_drop_form(&mut self, id: i64, cx: &mut Context<Self>) {
        self.drop_form = match self.drop_form {
            Some((open, _)) if open == id => None,
            _ => Some((id, None)),
        };
        cx.notify();
    }

    /// 書いた理由で取り下げてよいか確かめる（すぐには取り下げない）。
    fn ask_drop(&mut self, id: i64, reason: String, cx: &mut Context<Self>) {
        let reason = reason.trim().to_string();
        if reason.is_empty() {
            self.flash("取り下げる理由を書いてください");
        } else {
            self.drop_form = Some((id, Some(reason)));
        }
        cx.notify();
    }

    /// 確かめた理由で Change を取り下げる（人間の判断。Main session にも知らせる）。
    fn confirm_drop(&mut self, cx: &mut Context<Self>) {
        let Some((id, Some(reason))) = self.drop_form.clone() else {
            return;
        };
        match self.board.drop_change(id, &reason, "human") {
            Ok(_) => {
                self.flash(format!(
                    "Change #{id} を取り下げました（統合ツリーを作り直します）"
                ));
                self.drop_form = None;
                self.drop_input.update(cx, |i, cx| i.clear(cx));
            }
            Err(e) => self.flash(format!("取り下げられません: {e}")),
        }
        self.reload();
        cx.notify();
    }

    /// Change のチェックボックスを押す（選ぶ・外す）。選べないときは理由を出す。
    fn toggle_pick(&mut self, id: i64, cx: &mut Context<Self>) {
        if let Some(i) = self.picked.iter().position(|x| *x == id) {
            self.picked.remove(i);
            if self.picked.is_empty() {
                self.bundle_form = None;
            }
        } else {
            let all: Vec<&Change> = self
                .stacks
                .iter()
                .flat_map(|rs| rs.changes.iter())
                .collect();
            match all.iter().find(|c| c.id == id) {
                None => self.flash(format!("Change #{id} が見つかりません")),
                Some(c) => match changes::pick_block_reason(c, self.picked_repo()) {
                    Some(why) => self.flash(format!("Change #{id} は選べません: {why}")),
                    None => self.picked.push(id),
                },
            }
        }
        cx.notify();
    }

    /// 選んでいる Change のリポジトリ（選んでいなければ `None`）。
    fn picked_repo(&self) -> Option<&str> {
        let first = *self.picked.first()?;
        self.stacks
            .iter()
            .flat_map(|rs| rs.changes.iter())
            .find(|c| c.id == first)
            .map(|c| c.repo.as_str())
    }

    /// 変更スタックの絞り込みの項目を切り替える。隠れた Change は選択から外す
    /// （見えないものを選んだまま Bundle を作らないため）。
    fn toggle_stack_filter(&mut self, k: stack_filter::Kind, cx: &mut Context<Self>) {
        self.stack_filter.toggle(k);
        let n = self
            .stack_filter
            .retain_picked(&mut self.picked, &self.stacks);
        if n > 0 {
            self.flash(format!(
                "絞り込みで隠れた Change {n} 件を選択から外しました"
            ));
        }
        if self.picked.is_empty() {
            self.bundle_form = None;
        }
        cx.notify();
    }

    /// 変更スタックの絞り込みを既定（積み上げ中だけ）に戻す。
    fn reset_stack_filter(&mut self, cx: &mut Context<Self>) {
        self.stack_filter = Default::default();
        cx.notify();
    }

    /// 選択をすべて解除する（Bundle を作る欄も閉じる）。
    fn clear_picked(&mut self, cx: &mut Context<Self>) {
        self.picked.clear();
        self.bundle_form = None;
        cx.notify();
    }

    /// 選んだ Change から Bundle を作る欄を開く・閉じる。
    fn toggle_bundle_form(&mut self, cx: &mut Context<Self>) {
        self.bundle_form = match self.bundle_form {
            Some(_) => None,
            None if self.picked.is_empty() => {
                self.flash("Bundle にする Change を選んでください");
                None
            }
            None => Some(BundleMode::Pr),
        };
        cx.notify();
    }

    /// 選んだ Change から、書いたタイトルと選んだ mode で Bundle を作る。
    /// 人間が画面で作るので承認済みで作り、すぐに PR 用ブランチを作るかマージする（`Board::create_bundle_by_human`）。
    fn create_bundle_from_picked(&mut self, cx: &mut Context<Self>) {
        let Some(mode) = self.bundle_form else {
            return;
        };
        let Some(repo) = self.picked_repo().map(str::to_string) else {
            self.flash("Bundle にする Change を選んでください");
            cx.notify();
            return;
        };
        // 変更スタックに並んでいる順（積んだ順）にそろえる
        let order: Vec<i64> = self
            .stacks
            .iter()
            .filter(|rs| rs.repo == repo)
            .flat_map(|rs| rs.changes.iter().map(|c| c.id))
            .collect();
        let mut ids = self.picked.clone();
        ids.sort_by_key(|id| order.iter().position(|x| x == id).unwrap_or(usize::MAX));
        let title = self.bundle_title.read(cx).text();
        match self.board.create_bundle_by_human(&NewBundle {
            repo,
            title,
            note: String::new(),
            change_ids: ids,
            mode,
            auto: false,
            created_by: "human".into(),
        }) {
            Ok(b) => {
                self.flash(format!(
                    "Bundle #{} を作りました（承認済み。{}）",
                    b.id,
                    match b.mode {
                        BundleMode::Pr => "PR 用ブランチを作ります",
                        BundleMode::Merge => "分岐元のブランチへマージします",
                    }
                ));
                self.picked.clear();
                self.bundle_form = None;
                self.bundle_title.update(cx, |i, cx| i.clear(cx));
                self.reload();
                self.select(Sel::Bundle(b.id), cx);
            }
            Err(e) => self.flash(format!("Bundle を作れません: {e}")),
        }
        cx.notify();
    }

    /// 行うこと（PR 用ブランチ / 分岐元へのマージ）を選んで承認する。
    fn approve_bundle(&mut self, id: i64, mode: BundleMode, cx: &mut Context<Self>) {
        if let Err(e) = self.board.set_bundle_mode(id, mode) {
            self.flash(format!("Bundle #{id} を承認できません: {e}"));
            cx.notify();
            return;
        }
        self.decide_bundle(id, true, cx);
    }

    /// 失敗した Bundle を、行うことを選んで同じ Bundle のまま再挑戦する。
    /// 人間がボタンを押すこと自体が承認なので、承認済みとしてすぐに作り直す（`Board::retry_bundle`）。
    fn retry_bundle(&mut self, id: i64, mode: BundleMode, cx: &mut Context<Self>) {
        let done = self
            .board
            .set_bundle_mode(id, mode)
            .and_then(|_| self.board.retry_bundle(id, "human"));
        match done {
            Ok(_) => self.flash(format!("Bundle #{id} を同じ Bundle のまま再挑戦します")),
            Err(e) => self.flash(format!("Bundle #{id} を再挑戦できません: {e}")),
        }
        self.reload();
        cx.notify();
    }

    fn decide_bundle(&mut self, id: i64, approve: bool, cx: &mut Context<Self>) {
        let state = if approve {
            BundleState::Approved
        } else {
            BundleState::Rejected
        };
        if let Err(e) = self.board.set_bundle_state(id, state, None, None) {
            self.flash(format!("Bundle #{id} の判断を記録できませんでした: {e}"));
            self.reload();
            cx.notify();
            return;
        }
        let _ = self.board.add_message(
            &human_msg(
                None,
                MessageKind::Judgment,
                format!(
                    "Bundle #{id} を{}しました。",
                    match (approve, self.board.get_bundle(id).map(|b| b.mode)) {
                        (false, _) => "却下",
                        (true, Ok(BundleMode::Merge)) => "承認（分岐元へマージ）",
                        (true, _) => "承認（PR 用ブランチ）",
                    }
                ),
            )
            .reference(format!("bundle:{id}"))
            .notify(!approve),
        );
        self.reload();
        cx.notify();
    }

    fn open_explorer(&mut self, dir: String, cx: &mut Context<Self>) {
        let owner = self.explorer_owner(&dir);
        super::explorer::open(dir, self.account.color, Some(owner), cx);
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
}

impl Render for BoardApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.tui_focused = self.term.read(cx).focus.is_focused(window);
        self.win_h = f32::from(window.viewport_size().height);
        let content: AnyElement = match (self.project_form_view(cx), self.view, self.scope) {
            (Some(f), _, _) => f,
            (None, View::Board, Scope::Summary) => self.summary_view(cx).into_any_element(),
            (None, View::Board, _) => self.board_view(cx).into_any_element(),
            (None, View::History, _) => self.history_view(cx).into_any_element(),
            (None, View::Stack, _) => self.stack_view(cx).into_any_element(),
        };
        if self.side_select_for != Some(self.side) {
            self.side_select_for = Some(self.side);
            self.side_select.clear();
        }
        self.side_select.begin();
        let side: AnyElement = match self.side {
            Side::Main => self.main_panel(cx).into_any_element(),
            Side::Agent(id) => self.agent_panel(id, cx),
            Side::Activity => self.activity_panel(cx),
            Side::Log => self.log_panel(cx),
            Side::Links => self.links_panel(cx),
        };
        let (left_w, right_w) = self.layout.widths(f32::from(window.viewport_size().width));
        let right = (!self.layout.right_collapsed()).then(|| {
            let body = match self.layout.right_tab() {
                layout::RightTab::Projects => self.project_list(cx).into_any_element(),
                layout::RightTab::Detail => self.detail_panel(cx),
            };
            div()
                .flex()
                .flex_col()
                .w(px(right_w))
                .flex_shrink_0()
                .h_full()
                .overflow_hidden()
                .child(body)
        });
        let flash = self.flash.current(Duration::from_secs(4));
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
                    .when(!self.layout.left_collapsed(), |d| {
                        d.child(
                            // 中身が長くても右の欄へはみ出して描かないよう、欄の外は切る
                            div()
                                .w(px(left_w))
                                .flex_shrink_0()
                                .h_full()
                                .overflow_hidden()
                                .bg(theme::panel())
                                .child(side),
                        )
                        .child(self.resize_handle(layout::Edge::Left, cx))
                    })
                    .child(div().flex_1().min_w_0().h_full().child(content))
                    .when(right.is_some(), |d| {
                        d.child(self.resize_handle(layout::Edge::Right, cx))
                    })
                    .children(right)
                    .child(self.right_bar(cx)),
            )
            .when_some(flash, |d, f| d.child(toast(f, px(16.))))
            .when(self.accounts_open, |d| d.child(self.accounts_menu(cx)))
            .when(self.theme_open, |d| d.child(self.theme_menu(cx)))
            .children(self.context_menu(cx))
            .children(self.text_menu_view(cx))
            .children(self.resize_overlay(cx))
            .children(self.clear_recall_dialog(cx))
    }
}

impl BoardApp {
    /// 右のサイドバーの「詳細」: 選んだ要素の詳細。何も選んでいなければ案内だけ出す。
    fn detail_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let sel = self.sel;
        self.detail_select.begin();
        let Some(d) = self.detail(cx) else {
            return div()
                .p_4()
                .text_xs()
                .text_color(theme::dim())
                .child("ボードで Epic・Task・Change・Bundle を選ぶと、ここに詳細を出します")
                .into_any_element();
        };
        div()
            .flex()
            .flex_col()
            .size_full()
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
                self.selectable_frame(
                    text_select::TextArea::Detail,
                    div()
                        .id("detail")
                        .flex_1()
                        .min_h_0()
                        .p_4()
                        .overflow_y_scroll()
                        .track_scroll(&self.detail_scroll),
                    cx,
                )
                .child(d),
            )
            .into_any_element()
    }
}

// ---- この画面だけの部品 --------------------------------------------------

fn key_row(agent: &str, prefix: &str, cx: &mut Context<BoardApp>) -> impl IntoElement {
    let keys: [(&str, &str); 5] = [
        ("↑", "up"),
        ("↓", "down"),
        ("Enter", "enter"),
        ("Esc", "escape"),
        ("Tab", "tab"),
    ];
    // 欄が狭いときはボタンを折り返す（欄の外へはみ出さない）
    let mut row = div().flex().flex_wrap().items_center().gap_1().child(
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

/// 人間が止めたエージェントの状態の表示（入力待ち・確認待ちなどと並べて出す）。
const STOPPED_LABEL: &str = "止めた（指示待ち）";

fn agent_activity(agent: Option<&AgentView>, t: &Epic, held: bool) -> Option<String> {
    let a = agent?;
    if !a.live {
        return if t.state.is_finished() {
            None
        } else {
            Some("終了".into())
        };
    }
    let s = a.status.as_ref()?;
    let (base, _) = agent_state(a, held);
    let now = ccc2_board::now_ms();
    Some(match (&s.msg, base) {
        (_, BG_WAIT) => format!(
            "{base}: {}",
            background_summary(&a.background, now).unwrap_or_default()
        ),
        // 人間が止めた後（次の指示を待っている。送信待ちは保留中）は、ターンの最後の一言を出さない
        (_, STOPPED_LABEL) => format!("{base}{}", background_count(a)),
        (Some(m), _) if !m.is_empty() => format!("{base}: {m}{}", background_count(a)),
        _ => format!("{base}{}", background_count(a)),
    })
}

/// 裏の作業を待っている状態の名前（入力待ちと分ける）。
pub(super) const BG_WAIT: &str = "裏の作業待ち";

/// 動いているエージェントの状態の名前と色（一覧・詳細・会話欄の見出しで同じものを使う）。
/// ターンを終えていても、裏の作業（shell・サブエージェント・Monitor・起き直しの予定など）が残っていれば
/// 人間の入力ではなく、その終わりを待っている（docs/ccc2-background-wait.md）。
/// ただし人間が止めた後（`held`。次の指示を待っている）は、裏の作業が残っていても「止めた」を優先する
/// （残っている裏の作業は、一覧では数を添え、会話欄の見出しの下に並べる）。
pub(super) fn agent_state(a: &AgentView, held: bool) -> (&'static str, Rgba) {
    match a.status.as_ref().map(|s| s.state.as_str()) {
        Some("working") => ("作業中", theme::accent()),
        Some("blocked") => ("確認待ち", theme::warn()),
        Some("idle") | Some("done") if held => (STOPPED_LABEL, theme::warn()),
        Some("idle") | Some("done") if !a.background.is_empty() => (BG_WAIT, theme::teal()),
        Some("idle") | Some("done") => ("入力待ち", theme::ok()),
        Some("error") => ("エラー", theme::danger()),
        _ => ("起動中", theme::dim()),
    }
}

/// 作業中・確認待ちのときに、残っている裏の作業の数を添える。
fn background_count(a: &AgentView) -> String {
    match a.background.len() {
        0 => String::new(),
        n => format!("（裏の作業 {n} 件）"),
    }
}

/// 待っている裏の作業の 1 行の要約（最初のもの・ほかの件数・いつから・いちばん早い起き直しの予定）。
pub(super) fn background_summary(bg: &[BgTask], now: i64) -> Option<String> {
    let first = bg.first()?;
    let mut s = background_what(first);
    if bg.len() > 1 {
        s.push_str(&format!(" ほか {} 件", bg.len() - 1));
    }
    s.push_str(&format!(" · {}から", super::ago_at(now, first.started_at)));
    if let Some(w) = bg.iter().filter_map(|t| t.wake_at).min() {
        s.push_str(&format!(" · 起き直し {}", super::until_at(now, w)));
    }
    Some(s)
}

/// 裏の作業 1 つの、種類と中身。
fn background_what(t: &BgTask) -> String {
    if t.label.is_empty() {
        t.kind.title().to_string()
    } else {
        format!("{}「{}」", t.kind.title(), t.label)
    }
}

/// 裏の作業 1 つの説明（詳細と会話欄の見出しの下に並べる）。
pub(super) fn background_line(t: &BgTask, now: i64) -> String {
    let mut s = format!(
        "{} · {}から",
        background_what(t),
        super::ago_at(now, t.started_at)
    );
    if let Some(w) = t.wake_at {
        s.push_str(&format!(" · 起き直し {}", super::until_at(now, w)));
    }
    if t.recurring {
        s.push_str(" · 繰り返し");
    }
    if let Some(e) = t.last_event_at {
        s.push_str(&format!(" · 最後の知らせ {}", super::ago_at(now, e)));
    }
    if let Some(n) = &t.note {
        s.push_str(&format!(" · {n}"));
    }
    s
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

#[cfg(test)]
mod tests {
    use super::*;

    fn epic(project_id: Option<i64>, state: EpicState) -> Epic {
        let b = Board::open_in_memory().unwrap();
        let mut t = b.create_epic(&NewEpic::new("t", "g")).unwrap();
        t.project_id = project_id;
        t.state = state;
        t
    }

    #[test]
    fn scope_selects_tasks_of_the_project() {
        let (p1, none) = (
            epic(Some(1), EpicState::Running),
            epic(None, EpicState::Running),
        );
        assert!(Scope::Summary.includes(&p1) && Scope::Summary.includes(&none));
        assert!(Scope::Project(1).includes(&p1) && !Scope::Project(2).includes(&p1));
        assert!(!Scope::Project(1).includes(&none));
        assert!(Scope::Unassigned.includes(&none) && !Scope::Unassigned.includes(&p1));
    }

    #[test]
    fn agent_activity_describes_the_agent() {
        let running = epic(None, EpicState::Running);
        let done = epic(None, EpicState::Done);
        let agent = |live: bool, state: &str, msg: Option<&str>| AgentView {
            live,
            status: Some(ccc2_rt::Status {
                state: state.into(),
                msg: msg.map(str::to_string),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(agent_activity(None, &running, false), None);
        // 終わったエージェントは、Epic が終わっていなければ「終了」と出す
        assert_eq!(
            agent_activity(Some(&agent(false, "done", None)), &running, false).as_deref(),
            Some("終了")
        );
        assert_eq!(
            agent_activity(Some(&agent(false, "done", None)), &done, true),
            None
        );
        assert_eq!(
            agent_activity(
                Some(&agent(true, "working", Some("テスト中"))),
                &running,
                true
            )
            .as_deref(),
            Some("作業中: テスト中")
        );
        assert_eq!(
            agent_activity(Some(&agent(true, "blocked", Some(""))), &running, false).as_deref(),
            Some("確認待ち")
        );
        // 人間が止めた後は、入力待ちの代わりに「止めた」と出す（作業中なら作業中のまま）
        assert_eq!(
            agent_activity(Some(&agent(true, "idle", Some("x"))), &running, true).as_deref(),
            Some(STOPPED_LABEL)
        );
        assert_eq!(
            agent_activity(Some(&agent(true, "idle", None)), &running, false).as_deref(),
            Some("入力待ち")
        );
    }

    fn bg(kind: BgKind, label: &str, started_at: i64, wake_at: Option<i64>) -> BgTask {
        BgTask {
            kind,
            task_id: label.into(),
            label: label.into(),
            started_at,
            wake_at,
            recurring: false,
            last_event_at: None,
            note: None,
        }
    }

    #[test]
    fn background_work_is_not_waiting_for_input() {
        let now = ccc2_board::now_ms();
        let mut a = AgentView {
            live: true,
            status: Some(ccc2_rt::Status {
                state: "idle".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(agent_state(&a, false).0, "入力待ち");
        a.background = vec![
            bg(BgKind::Shell, "テストを流す", now - 5 * 60_000, None),
            bg(
                BgKind::Wakeup,
                "結果を見に戻る",
                now - 60_000,
                Some(now + 20 * 60_000 + 500),
            ),
        ];
        let (label, color) = agent_state(&a, false);
        assert_eq!(label, BG_WAIT);
        assert_ne!(color, agent_state(&AgentView::default(), false).1);
        let running = epic(None, EpicState::Running);
        assert_eq!(
            agent_activity(Some(&a), &running, false).as_deref(),
            Some(
                "裏の作業待ち: コマンド「テストを流す」 ほか 1 件 · 5 分前から · 起き直し あと 20 分"
            )
        );
        assert_eq!(
            background_line(&a.background[1], now),
            "起き直し（ScheduleWakeup）「結果を見に戻る」 · 1 分前から · 起き直し あと 20 分"
        );
        // 作業中は「作業中」のまま、残りの数を添える
        a.status.as_mut().unwrap().state = "working".into();
        assert_eq!(
            agent_activity(Some(&a), &running, false).as_deref(),
            Some("作業中（裏の作業 2 件）")
        );
        // 人間の確認が要るときは、裏の作業があっても確認待ち
        a.status.as_mut().unwrap().state = "blocked".into();
        assert_eq!(agent_state(&a, false).0, "確認待ち");
        // 人間が止めた後は、裏の作業が残っていても「止めた」を優先し、残りの数を添える
        a.status.as_mut().unwrap().state = "idle".into();
        assert_eq!(agent_state(&a, true).0, STOPPED_LABEL);
        assert_eq!(
            agent_activity(Some(&a), &running, true).as_deref(),
            Some("止めた（指示待ち）（裏の作業 2 件）")
        );
    }
}

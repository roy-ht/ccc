//! Task Board と実行基盤をつなぐ常駐処理（GUI とは別スレッド）。
//!
//! - 待機中の Epic に Epic Agent を起動し、状態報告（OSC 7501）を Epic の状態に反映する
//! - 送信待ち（outbox）を、届けられるようになった時点で届ける（切断中は溜めておく）
//! - Task Board に入った報告・相談・質問を、まとめて Main session に知らせる
//! - 終わった Epic の成果を変更スタックに積み、承認された Bundle から PR 用ブランチを作る
//! - 人間が対応する出来事を、macOS の通知と Slack の Webhook で知らせる（alerts.rs）
//! - 認証を確かめ、認証切れならログインして、止まっていたエージェントに続きを促す（auth.rs）

use crate::auth::{self, AuthState};
use crate::config::{Account, Paths};
use crate::launch;
use crate::msg::{CccMsg, ccc_msg};
use crate::screen_reader::ScreenReader;
use crate::stack;
use crate::statusline::{self, AgentInfo};
use ccc2_board::*;
use ccc2_rt::{Client, Event, EventStream, Runtime, Status, TerminalInfo};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod alerts;
mod epics;
mod gateway_watch;
mod keepalive;
mod login;
mod merges;
mod notify;
#[cfg(test)]
pub(crate) use notify::compose_notification;
mod runtime;
mod runtime_build;
pub use runtime_build::RuntimeNote;
pub mod stop;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_auto_resume;
#[cfg(test)]
mod tests_reopen;
#[cfg(test)]
mod tests_resync;
mod watch;
mod workspace;
pub use workspace::WsView;

/// GUI から頼む操作（実行基盤を触るもの）。Task Board への書き込みは GUI が直接行う。
#[derive(Debug, Clone)]
pub enum Cmd {
    /// エージェントにキーを送る（`enter` / `esc` / `up` / `down` / `1` など）
    Keys {
        agent: String,
        keys: Vec<String>,
    },
    /// Esc（なければ ctrl+c）を送る（ログインをやめるとき）
    Interrupt {
        agent: String,
    },
    /// 人間が作業中のエージェントを途中で止める（Esc を送り、解くまで送信待ちを保留する。stop.rs）
    Stop {
        agent: String,
    },
    /// 人間が Main session に渡した入力を訂正する: 作業中なら止めて（Esc。止めた状態にはしない）から、
    /// 訂正の印付きの文を送信待ちに入れる（correction.rs・stop.rs）。
    /// original: 元の入力（札と包みを外したもの）/ tag: 元の入力の Project の札 / text: 直した文
    Correct {
        original: String,
        tag: Option<String>,
        text: String,
    },

    /// 画面を読み直して共有状態に入れる
    Read {
        agent: String,
    },
    RestartMain,
    /// workspace のマウント（Keeper のログイン待ち）をやめ、keeper shell を終える（画面のボタン）
    CancelWorkspaceMount,
    /// workspace の「Finder で開く」「閉じる」（画面のボタン。人間の頼み。orchestrator/workspace.rs）
    WorkspaceRequest(crate::account_ws::Request),
    /// 直近の会話の記憶を消して Main session を起動し直す（人間が確認の窓で「消す」を押したとき。specs/ccc2/memory.md 4.3）
    ClearRecallAndRestartMain,
    /// 変更スタックを読み直す
    RefreshStack,
    /// 確認・質問に、画面のボタンで選んだ答えを送る（確かめながら。answer.rs）
    Answer(Box<crate::answer::Job>),
    /// 文字を貼り付けて Enter（ログインのコードなど）
    Send {
        agent: String,
        text: String,
    },
    /// ログインを始める（人間がボタンを押したとき）
    Login,
    /// 認証を確かめ直す
    CheckAuth,
    /// 設定が変わった（secret の割り当て・認証の扱いなど。次に起動するエージェントから反映）
    AccountUpdated(Box<Account>),
    /// オーケストレーターを止める（ccc2 の終了時など。ウィンドウを閉じただけでは送らない）
    Shutdown,
    Rt(Box<Event>),
    /// 出来事の購読が切れた（購読を始めたときの `events_epoch` と理由。前の購読の切れ目は無視する）
    RtDisconnected(u64, String),
}

#[derive(Debug, Clone, Default)]
pub struct AgentView {
    pub address: String,
    pub live: bool,
    pub status: Option<Status>,
    pub turn: Option<u64>,
    pub screen: Option<String>,
    pub screen_at: Option<Instant>,
    /// 端末のカーソル（`screen` の中の位置。TUI の画面に描く）
    pub cursor: Option<ccc2_rt::ScreenCursor>,
    /// `screen` と同じ行に SGR の飾りを付けたもの（TUI の画面で反転などを描く）
    pub styled: Option<String>,
    /// statusLine から受け取った状態（モデル・コンテキスト量・コストなど）
    pub info: Option<AgentInfo>,
    /// 待っている裏の作業（会話の記録から。古い順。docs/ccc2-background-wait.md）
    pub background: Vec<BgTask>,
    /// 端末が終わったときの終わり方（実行基盤の終了の理由と終了コード。動いている間は None）
    pub exit: Option<AgentExit>,
}

/// エージェントの端末の終わり方（実行基盤の `finished` の reason と終了コード。docs/ccc2-runtime-missed.md）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AgentExit {
    pub code: Option<i32>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub enum RtState {
    #[default]
    Starting,
    Ready,
    Error(String),
}

/// GUI と共有する状態。
#[derive(Debug, Default)]
pub struct Shared {
    pub runtime: RtState,
    /// 実行基盤の入れ替えの知らせ（入れ替えた・入れ替えられない。runtime_build.rs）
    pub runtime_note: Option<RuntimeNote>,
    pub agents: HashMap<String, AgentView>,
    pub log: VecDeque<(i64, String)>,
    /// 変更スタックの読み直し回数（GUI の再描画のきっかけ）
    pub stack_rev: u64,
    /// 会話の履歴を取り込んだ回数（会話の画面の読み直しのきっかけ）
    pub chat_rev: u64,
    pub auth: AuthState,
    /// 認証切れで止まっているエージェント
    pub auth_stalled: Vec<String>,
    /// claude の設定に問題があり、エージェントを起動できない理由
    pub profile_error: Option<String>,
    /// 画面のボタンで選んだ答えを送っている・送れなかったこと（エージェントごと）
    pub answers: HashMap<String, crate::answer::AnswerState>,
    /// 人間の打鍵（TUI の画面の直接操作）を送る持ち手（オーケストレーターが作る）
    pub typer: Option<crate::typer::Typer>,
    /// GUI が出す・消す macOS の通知（GUI が取り出す。alerts.rs）
    pub mac_alerts: Vec<crate::alerts::MacAlert>,
    /// 入力欄から Main session に送った入力を、渡す前に送信待ちに置く時間（ミリ秒。設定の `main_send_grace_secs`）。
    /// 画面の残り時間に使う
    pub send_grace_ms: i64,
    /// アカウントの workspace（使う設定のときだけ。orchestrator/workspace.rs）
    pub workspace: Option<WsView>,
}

impl Shared {
    pub fn log(&mut self, s: impl Into<String>) {
        let s = s.into();
        eprintln!("ccc2: {s}");
        self.log.push_back((now_ms(), s));
        while self.log.len() > 200 {
            self.log.pop_front();
        }
    }
}

pub type SharedRef = Arc<Mutex<Shared>>;

/// 入力欄から Main session に送った入力を、渡す前に送信待ちに置く時間（ミリ秒）。
pub fn send_grace_ms(account: &Account) -> i64 {
    (account.main_send_grace_secs.min(3600) * 1000) as i64
}

/// Main session を止めて（`stop`）から、直近の会話の記憶を消した時刻を残す。
fn clear_after_stop(board: &Board, stop: impl FnOnce()) -> Result<i64, ccc2_board::Error> {
    stop();
    board.clear_recall()
}

pub struct Orchestrator {
    account: Account,
    paths: Paths,
    runtime: Runtime,
    board: Board,
    /// 会話の履歴（開けなければ取り込まない）
    chat: Option<ChatStore>,
    last_ingest: Option<Instant>,
    client: Option<Arc<Client>>,
    /// 画面に出すための読み直し（別のスレッド）
    screens: ScreenReader,
    /// 人間の打鍵を送るスレッド（捨てると止まる）
    _typer: crate::typer::TyperGuard,
    shared: SharedRef,
    tx: Sender<Cmd>,
    rx: Receiver<Cmd>,
    /// address → 名前
    names: HashMap<String, String>,
    /// 権限確認で要判断にした Epic
    blocked_epics: HashSet<i64>,
    /// 前の tick で動いていたエージェント（止まったら利用量の起動を閉じる）
    live_agents: HashSet<String>,
    /// 状態報告の無い・入力待ちのエージェントの画面を最後に確かめた時刻
    trust_checked: HashMap<String, Instant>,
    /// 画面に Claude Code の確認が出ていて「確認待ち」にしたエージェント → その前の状態の報告
    screen_prompts: HashMap<String, Option<Status>>,
    /// 終わった Epic のエージェントを止める予定時刻
    stop_at: HashMap<i64, Instant>,
    main_started_at: Option<Instant>,
    /// 起動中の Main session が知っている決まりごと（変わったら [ccc] で差分を知らせる）
    rules_seen: Option<RulesSeen>,
    /// Epic Agent に渡す共通の決まりごと（None なら今のものを基準にするだけ）
    epic_rules_seen: Option<EpicRulesSeen>,
    last_rules_check: Option<Instant>,
    last_main_notify: Option<Instant>,
    /// Main session が最後の入力に答え終わったか（知らせを Project ごとに送る順番に使う。notify.rs）
    main_turn: notify::MainTurn,
    /// 人間への通知（台帳の更新と配り）を最後に行った時刻
    last_alerts: Option<Instant>,
    last_alert_prune: Option<Instant>,
    last_merge_check: Option<Instant>,
    /// 今あるデータからフィーチャーブランチへ移る処理を最後に行った時刻
    last_adopt: Option<Instant>,
    /// マージの順番待ち（動いているマージの前のテストなど）
    merges: stack::MergeQueue,
    last_link_sync: Option<Instant>,
    last_tidy: Option<Instant>,
    /// 動いている Epic Agent を最後に数えた時刻（スリープを止める。keep_awake.rs）
    last_keep_awake: Option<Instant>,
    /// 止まっている間のキャッシュを保つ入力を最後に判断した時刻と、エージェントごとの台帳（cache_keepalive.rs）
    last_keepalive: Option<Instant>,
    keepalive: crate::cache_keepalive::Book,
    /// ccc2 の外の worktree を最後に見回った時刻（None なら起動してまだ）
    last_stray_patrol: Option<Instant>,
    /// 次の機会に ccc2 の外の worktree を見回る（Epic の worktree を片付けたときなど）
    stray_wanted: bool,
    /// MCP の gateway の見張り（gateway_watch.rs）
    gw: gateway_watch::GwWatch,
    /// 実行基盤の core のビルドの見張り（runtime_build.rs）
    rt_build: runtime_build::RtBuildWatch,
    /// 出来事の購読の数え（入れ替えた後に、前の購読の切れ目を見分ける）
    events_epoch: u64,
    /// 見回りのスレッドが動いている
    stray_busy: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// 中に別の worktree があって、片付けを待っている Epic
    nested_waiting: HashSet<i64>,
    /// 基準のブランチを決められなかった Epic（git で管理していないなど。何度も試さない）
    base_tried: HashSet<i64>,
    last_connect_try: Option<Instant>,
    auth: AuthState,
    auth_checked_at: Option<Instant>,
    /// ログインの後に続きを促した時刻（エージェントごと）。すぐまた認証エラーなら、ログインでは直らないとみなす
    resumed_at: HashMap<String, Instant>,
    /// 続きを促したが、まだ作業を始めていないエージェント（古い画面のエラーを拾わないよう、確かめない）
    awaiting_work: HashSet<String>,
    /// 認証切れで止まっているエージェント（ログインの後に続きを促す）
    auth_stalled: HashSet<String>,
    /// 認証の欠落の 401 で止まったと知らせたエージェント（促さない。エラーなしで応答を終えたら外す）
    auth_missing: HashSet<String>,
    /// 画面に認証エラーが出ていないか確かめるエージェント
    auth_scan: HashSet<String>,
    /// 403 で止まって、促し直しを待っているエージェント（auth_retry.rs）
    auth_retry: crate::auth_retry::Book,
    last_late_check: Option<Instant>,
    last_profile_check: Option<Instant>,
    /// 設定ファイルの更新時刻（ほかのウィンドウでの変更を読み直すため）
    config_mtime: Option<std::time::SystemTime>,
    /// 状態ファイルの更新時刻（エージェントごと）
    info_mtime: HashMap<String, std::time::SystemTime>,
    /// 作業ディレクトリ → (ブランチ, 読んだ時刻)
    branches: HashMap<String, (Option<String>, Instant)>,
    /// アカウントの workspace の見張り（orchestrator/workspace.rs）
    ws: workspace::WsWatch,
}

/// 起動中の Main session が知っている決まりごと: 起動のときに渡した、または前に知らせた一覧と、その指紋。
/// 次に変わったとき、この一覧との差分だけを知らせる。
#[derive(Debug, Clone)]
pub struct RulesSeen {
    pub fp: u64,
    pub common: Vec<MemoryItem>,
    pub account: Vec<MemoryItem>,
    /// 前に知らせた送信待ちの番号（まだ届いていなければ、次は全部の一覧に戻す）
    pub notice: Option<i64>,
}

impl RulesSeen {
    /// 起動のときに渡した一覧を基準にする。
    pub fn launched(common: &[MemoryItem], account: &[MemoryItem]) -> RulesSeen {
        RulesSeen {
            fp: memory::rules_fingerprint(common, account),
            common: common.to_vec(),
            account: account.to_vec(),
            notice: None,
        }
    }
}

/// 前に知らせた送信待ちが宛先に届いていない（まだ送れていない・人間が取り消した）か。
fn missed(board: &Board, notice: Option<i64>) -> bool {
    notice.is_some_and(|id| !board.outbox_delivered(id).unwrap_or(false))
}

/// 決まりごとが変わったかを確かめ、変わっていれば Main session への知らせを送信待ちに入れる。
/// `seen` は起動中の Main が知っている一覧（None なら今のものを基準にするだけ）。
/// Main が自分で変えた分（MCP が残した指紋と同じ）は知らせない。新しい基準と、知らせたかを返す。
/// 知らせは前の一覧との差分（直した・足した・消した）。前の知らせがまだ届いていない（差分が重なる）ときは全部の一覧
pub fn check_rules(
    board: &Board,
    common: &[MemoryItem],
    seen: Option<RulesSeen>,
) -> (Option<RulesSeen>, bool) {
    let Ok(mine) = board.list_rules() else {
        return (seen, false);
    };
    let fp = memory::rules_fingerprint(common, &mine);
    let now = |notice| RulesSeen {
        notice,
        ..RulesSeen::launched(common, &mine)
    };
    let prev = match seen {
        // 基準が無い（起動の後の最初）: 今のものを基準にするだけ
        None => return (Some(now(None)), false),
        // 変わっていない: 前の知らせが届いたかは引き継ぐ
        Some(s) if s.fp == fp => return (Some(now(s.notice)), false),
        Some(s) => s,
    };
    let ack = board.get_meta(memory::RULES_ACK_KEY).ok().flatten();
    if ack.as_deref() == Some(fp.to_string().as_str()) {
        // Main が自分で変えた: 今の一覧を知っている。前の知らせが届いたかは引き継ぐ
        return (Some(now(prev.notice)), false);
    }
    let diff = memory::main_rules_diff((&prev.common, &prev.account), (common, &mine));
    let text = if diff.is_empty() || missed(board, prev.notice) {
        rules_notice(common, &mine)
    } else {
        rules_diff_notice(&diff)
    };
    match board.enqueue(launch::MAIN, &text) {
        Ok(id) => (Some(now(Some(id))), true),
        Err(_) => (Some(now(None)), false),
    }
}

/// 決まりごとが変わったときの、Main session への知らせ（全部の一覧）。Main に渡すもの（渡す先が Main・両方の共通の
/// 決まりごとと、このアカウントの決まりごと）を渡す先つきで並べ、Epic Agent にだけ渡すものは番号だけ添える。
/// 前の一覧が分からない・前の知らせが届いていないときに使う。
pub fn rules_notice(common: &[MemoryItem], mine: &[MemoryItem]) -> String {
    format!(
        "[ccc] 人間が ccc2 の画面で決まりごとを変えました。これからは次の一覧に従ってください（起動のときに渡した一覧より、こちらが新しい内容です）。\n\n{}",
        memory::format_rules(common, mine, memory::RulesView::MainNotice)
    )
}

/// 決まりごとが変わったときの、Main session への知らせ（変わったものだけ）。
pub fn rules_diff_notice(diff: &[String]) -> String {
    format!(
        "[ccc] 人間が ccc2 の画面で決まりごとを変えました。変わったものだけを知らせます（ほかは前のまま。全部は rules の list で見られます）。これからはこの内容に従ってください。\n\n{}\n",
        diff.join("\n")
    )
}

/// 動いている Epic Agent が知っている、Epic Agent に渡す共通の決まりごと（前に知らせた一覧）と、
/// Epic Agent ごとの前の知らせ（まだ届いていなければ、その Epic Agent には全部の一覧に戻す）。
#[derive(Debug, Clone)]
pub struct EpicRulesSeen {
    pub fp: u64,
    pub common: Vec<MemoryItem>,
    pub notices: HashMap<String, i64>,
}

/// Epic Agent に渡す共通の決まりごとが変わったかを確かめ、変わっていれば `agents`（動いている Epic Agent）に
/// 差分（前の知らせが届いていない Epic Agent には全部の一覧）を送信待ちに入れる。
/// `seen` が None なら今のものを基準にするだけ。新しい基準と、知らせた先を返す。
pub fn check_epic_rules(
    board: &Board,
    common: &[MemoryItem],
    seen: Option<EpicRulesSeen>,
    agents: &[String],
) -> (Option<EpicRulesSeen>, Vec<String>) {
    let fp = memory::epic_rules_fingerprint(common);
    let prev = match seen {
        // 基準が無い（起動の後の最初）: 今のものを基準にするだけ
        None => {
            let now = EpicRulesSeen {
                fp,
                common: common.to_vec(),
                notices: HashMap::new(),
            };
            return (Some(now), vec![]);
        }
        Some(s) if s.fp == fp => return (Some(s), vec![]),
        Some(s) => s,
    };
    let diff = memory::epic_rules_diff(&prev.common, common);
    let full = epic_rules_notice(common);
    let short = (!diff.is_empty()).then(|| epic_rules_diff_notice(&diff));
    let mut notices = HashMap::new();
    let mut sent = vec![];
    for a in agents {
        let text = match &short {
            Some(t) if !missed(board, prev.notices.get(a).copied()) => t,
            _ => &full,
        };
        if let Ok(id) = board.enqueue(a, text) {
            notices.insert(a.clone(), id);
            sent.push(a.clone());
        }
    }
    (
        Some(EpicRulesSeen {
            fp,
            common: common.to_vec(),
            notices,
        }),
        sent,
    )
}

/// Epic Agent に渡す共通の決まりごとが変わったときの、動いている Epic Agent への知らせ（全部の一覧）。
pub fn epic_rules_notice(common: &[MemoryItem]) -> String {
    let section = memory::epic_rules_section(common);
    let body = if section.is_empty() {
        "（Epic Agent に渡す決まりごとは、今はありません）\n".to_string()
    } else {
        section.trim_start().to_string()
    };
    format!(
        "[ccc] 人間が ccc2 の画面で、Epic Agent に渡す決まりごと（アカウント共通）を変えました。役割の説明にある「人間の決まりごと」より、こちらが新しい内容です。これからの作業は次の一覧に従ってください（今の作業はそのまま続けます。返事は要りません）。\n\n{body}"
    )
}

/// Epic Agent に渡す共通の決まりごとが変わったときの、動いている Epic Agent への知らせ（変わったものだけ）。
pub fn epic_rules_diff_notice(diff: &[String]) -> String {
    format!(
        "[ccc] 人間が ccc2 の画面で、Epic Agent に渡す決まりごと（アカウント共通）を変えました。変わったものだけを知らせます（ほかは役割の説明にある「人間の決まりごと」のまま）。これからの作業はこの内容に従ってください（今の作業はそのまま続けます。返事は要りません）。\n\n{}\n",
        diff.join("\n")
    )
}

/// 待機中の Epic（`ready`: 起動の順に並んだもの）のうち、今起動するものを決める。
/// 返すのは（リモートの Project の Epic、起動する Epic）。
/// - 手動の Epic は人間が今使いたいものなので、同時に動かせる数（`max_workers`）に数えず、待たせずに先に起動する
/// - 普通の Epic は、動いている普通の Epic（実行中・要判断）の数が `max_workers` に届くまで、優先度の順に起動する
fn start_order(ready: Vec<Epic>, all: &[Epic], max_workers: usize) -> (Vec<Epic>, Vec<Epic>) {
    let running = all
        .iter()
        .filter(|t| !t.manual && matches!(t.state, EpicState::Running | EpicState::NeedsDecision))
        .count();
    let mut slots = max_workers.saturating_sub(running);
    let (remote, local): (Vec<Epic>, Vec<Epic>) =
        ready.into_iter().partition(|e| e.machine.is_some());
    let (manual, normal): (Vec<Epic>, Vec<Epic>) = local.into_iter().partition(|e| e.manual);
    let mut start = manual;
    for e in normal {
        if slots == 0 {
            break;
        }
        slots -= 1;
        start.push(e);
    }
    (remote, start)
}

const NOTIFY_INTERVAL: Duration = Duration::from_secs(2);
/// 操作が続いても、定期処理はこの間隔で回す。
const TICK_EVERY: Duration = Duration::from_millis(400);

impl Orchestrator {
    pub fn new(
        account: Account,
        paths: Paths,
        runtime: Runtime,
        shared: SharedRef,
    ) -> Result<(Self, Sender<Cmd>), String> {
        let (tx, rx) = std::sync::mpsc::channel();
        shared.lock().unwrap().send_grace_ms = send_grace_ms(&account);
        let board = open_board(&paths)?;
        let chat = ChatStore::open(&paths.chat_db()).ok();
        // アカウント共通の決まりごと（無ければ作り、最初の内容を入れる）
        if let Err(e) = CommonRules::open(&memory::common_rules_path(&crate::config::root())) {
            eprintln!("ccc2: アカウント共通の決まりごとを開けません: {e}");
        }
        let screens = ScreenReader::spawn(runtime.socket(), shared.clone(), &account.name);
        let (typer, typer_guard) = crate::typer::Typer::spawn(
            runtime.socket(),
            shared.clone(),
            screens.requests(),
            &account.name,
        );
        shared.lock().unwrap().typer = Some(typer);
        let o = Orchestrator {
            account,
            paths,
            runtime,
            board,
            chat,
            last_ingest: None,
            client: None,
            screens,
            _typer: typer_guard,
            shared,
            tx: tx.clone(),
            rx,
            names: HashMap::new(),
            blocked_epics: HashSet::new(),
            live_agents: HashSet::new(),
            trust_checked: HashMap::new(),
            screen_prompts: HashMap::new(),
            stop_at: HashMap::new(),
            main_started_at: None,
            rules_seen: None,
            epic_rules_seen: None,
            last_rules_check: None,
            last_main_notify: None,
            main_turn: Default::default(),
            last_alerts: None,
            last_alert_prune: None,
            last_merge_check: None,
            last_adopt: None,
            merges: Default::default(),
            last_link_sync: None,
            last_tidy: None,
            last_keep_awake: None,
            last_keepalive: None,
            keepalive: Default::default(),
            // 起動して 1 分ほど経ってから最初に見回る（動いているエージェントを読み終えてから）
            last_stray_patrol: Instant::now().checked_sub(Duration::from_secs(3600 - 60)),
            gw: Default::default(),
            rt_build: Default::default(),
            events_epoch: 0,
            stray_wanted: false,
            stray_busy: Default::default(),
            base_tried: HashSet::new(),
            nested_waiting: HashSet::new(),
            last_connect_try: None,
            auth: AuthState::Unknown,
            auth_checked_at: None,
            resumed_at: HashMap::new(),
            awaiting_work: HashSet::new(),
            auth_stalled: HashSet::new(),
            auth_missing: HashSet::new(),
            auth_scan: HashSet::new(),
            auth_retry: Default::default(),
            last_late_check: None,
            last_profile_check: None,
            config_mtime: std::fs::metadata(crate::config::Config::path())
                .and_then(|m| m.modified())
                .ok(),
            info_mtime: HashMap::new(),
            branches: HashMap::new(),
            ws: Default::default(),
        };
        Ok((o, tx))
    }

    /// Task Board への書き込みの失敗を記録に残す（処理は続ける）。
    fn check<T, E: std::fmt::Display>(&self, r: Result<T, E>) -> Option<T> {
        match r {
            Ok(v) => Some(v),
            Err(e) => {
                self.log(format!("Task Board に書けません: {e}"));
                None
            }
        }
    }

    /// ccc2 の記録を Task Board に書く（失敗は記録に残して続ける）。
    fn post(&self, m: NewMessage) {
        self.check(self.board.add_message(&m));
    }

    fn log(&self, s: impl Into<String>) {
        self.shared().log(s);
    }

    /// GUI と共有する状態を開く（ほかのスレッドが持ったまま落ちていたら、ここも落ちる）。
    fn shared(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.shared.lock().unwrap()
    }

    pub fn run(mut self) {
        // 前の回から残っている、終わった Epic あての送信待ちを片付ける（届かないのに「届いていません」と知らせないよう）
        self.drop_finished_outbox();
        self.run_loop();
        // keeper shell を終え、外せる workspace を外す（orchestrator/workspace.rs）
        self.shutdown_workspace();
        // 終わるときは、このアカウントの分のスリープの止めを外す（プロセスが終われば OS も外す）
        crate::keep_awake::report(&self.account.id, Vec::new());
    }

    fn run_loop(&mut self) {
        loop {
            match self.rx.recv_timeout(TICK_EVERY) {
                Ok(Cmd::Shutdown) => return,
                Ok(cmd) => {
                    let started = Instant::now();
                    self.handle(cmd);
                    // 溜まっているものはまとめて処理する。ただし定期処理（送信待ちの配達など）を止めないよう、
                    // 一定時間で区切る（残りは次の回に）
                    while started.elapsed() < TICK_EVERY
                        && let Ok(cmd) = self.rx.try_recv()
                    {
                        if matches!(cmd, Cmd::Shutdown) {
                            return;
                        }
                        self.handle(cmd);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            self.tick();
        }
    }

    fn handle(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Rt(e) => self.on_event(*e),
            Cmd::RtDisconnected(epoch, why) => {
                // 実行基盤を入れ替えた後に届く、前の core の購読の切れ目は無視する
                if epoch == self.events_epoch {
                    self.drop_client(&why)
                }
            }
            Cmd::Keys { agent, keys } => {
                if let Some(c) = self.connect() {
                    let k: Vec<&str> = keys.iter().map(String::as_str).collect();
                    if let Err(e) = c.keys(&agent, &k) {
                        self.log(format!("{agent} にキーを送れません: {e}"));
                    }
                    self.screens.request(&agent);
                }
            }
            Cmd::Interrupt { agent } => {
                if let Some(c) = self.connect()
                    && let Err(e) = c.interrupt(&agent)
                {
                    self.log(format!("{agent} を止められません: {e}"));
                }
            }
            Cmd::Stop { agent } => self.stop_agent(&agent),
            Cmd::Correct {
                original,
                tag,
                text,
            } => self.correct_main(&original, tag.as_deref(), &text),
            Cmd::Read { agent } => self.screens.request(&agent),
            Cmd::RestartMain => {
                if let Some(c) = self.connect() {
                    let _ = c.kill(launch::MAIN);
                    let _ = c.rm(launch::MAIN);
                    self.main_started_at = None;
                    self.log("Main session を再起動します");
                }
            }
            Cmd::ClearRecallAndRestartMain => {
                let c = self.connect();
                // 先に止めてから消した時刻を残す（止めるまでに書かれた会話も、起動し直した Main に渡さない）
                let cleared = clear_after_stop(&self.board, || {
                    if let Some(c) = &c {
                        let _ = c.kill(launch::MAIN);
                        let _ = c.rm(launch::MAIN);
                    }
                });
                match cleared {
                    Ok(_) => {
                        self.main_started_at = None;
                        self.log("直近の会話の記憶を消しました。Main session を起動し直します");
                    }
                    Err(e) => self.log(format!("直近の会話の記憶を消せません: {e}")),
                }
            }
            Cmd::RefreshStack => {
                self.check_merged(true);
            }
            Cmd::Answer(job) => {
                self.screens.request(&job.agent);
                crate::answer::spawn(self.runtime.socket(), self.shared.clone(), *job);
            }
            Cmd::Send { agent, text } => {
                if let Some(c) = self.connect() {
                    if let Err(e) = c.send(&agent, &text) {
                        self.log(format!("{agent} に送れません: {e}"));
                    }
                    self.screens.request(&agent);
                }
            }
            Cmd::Login => {
                if let Some(c) = self.connect() {
                    self.start_login(&c, "人間がログインを始めました");
                }
            }
            Cmd::CheckAuth => self.check_auth(),
            Cmd::CancelWorkspaceMount => self.cancel_workspace_mount(),
            Cmd::WorkspaceRequest(r) => self.workspace_request(r),
            Cmd::Shutdown => {}
            Cmd::AccountUpdated(a) => {
                self.account = *a;
                self.shared.lock().unwrap().send_grace_ms = send_grace_ms(&self.account);
                self.log("設定を読み直しました（次に起動するエージェントから反映）");
                self.check_auth();
            }
        }
    }

    fn tick(&mut self) {
        self.read_infos();
        self.track_runs();
        self.ingest_chat();
        self.watch_config();
        self.watch_rules();
        // 作られた Epic の基準のブランチを決める（作ったときの本体のブランチを覚えるため、すぐに行う）
        self.settle_base_branches();
        // マージの順番待ち・載せ替えは実行基盤を使わないので、つながっていなくても行う
        self.process_merges();
        // MCP の gateway（動いていなければ起動し直す・同意が要るサーバーを知らせる）
        self.watch_gateway();
        // 人間への通知は Task Board だけを使うので、実行基盤につながっていなくても行う
        self.alerts();
        self.keep_awake();
        // 同梱の ccc2-runtime が置き換わったばかりで待っていたら、実行基盤のビルドを確かめ直す
        self.recheck_runtime_build();
        // アカウントの workspace（頼まれたマウント・自動で外す・ロックとスリープ。keeper shell は実行基盤が要る）
        self.watch_workspace();
        let Some(c) = self.connect() else {
            self.notice_late(Some("ccc2 が実行基盤につながっていないため、送れません"));
            return;
        };
        self.check_profile();
        self.ensure_auth(&c);
        self.scan_auth(&c);
        self.retry_auth();
        // 認証が切れている間は、新しく起動しても送っても失敗するだけなので待つ（送信待ちに溜めておく）
        let blocked = self.auth.blocks() || self.profile_error().is_some();
        // 届かないまま 2 分過ぎた Epic Agent への入力を Main session に知らせる（送るのを止めている間も。notify.rs）
        let paused = if self.auth.blocks() {
            Some(
                "Claude の認証が切れている（ログインの待ち）ため、ccc2 が送るのを止めています。認証が戻ったら送ります",
            )
        } else if self.profile_error().is_some() {
            Some("アカウントの設定に問題があるため、ccc2 が送るのを止めています")
        } else {
            None
        };
        self.notice_late(paused);
        if !blocked {
            self.ensure_main(&c);
        }
        self.scan_prompts(&c);
        if !blocked {
            self.start_ready_epics(&c);
        }
        self.watch_epics(&c);
        if !blocked {
            self.deliver_outbox(&c);
            self.notify_main(&c);
            self.keepalive(&c);
        }
        self.check_merged(false);
        self.sync_links();
        self.tidy_worktrees();
    }

    /// 動いている Epic Agent があれば、Mac がスリープしないようにする（無くなったら外す。keep_awake.rs）。
    fn keep_awake(&mut self) {
        if !due(&mut self.last_keep_awake, Duration::from_secs(2)) {
            return;
        }
        // 読めないときは今のままにする（読み直せたら合わせる）
        let Ok(held) = self.board.held_agents() else {
            return;
        };
        // 共有の状態の鍵を持ったまま Task Board を読まないよう、先にエージェントの状態だけで絞る
        let candidates = crate::keep_awake::busy_agents(&self.shared().agents, &held, |_| true);
        let busy = candidates
            .into_iter()
            .filter(|n| {
                launch::epic_id_of_agent(n).is_some_and(|id| {
                    self.board
                        .get_epic(id)
                        .is_ok_and(|e| e.state == EpicState::Running)
                })
            })
            .collect();
        crate::keep_awake::report(&self.account.id, busy);
    }

    fn agent(&self, name: &str) -> Option<AgentView> {
        self.shared().agents.get(name).cloned()
    }
}

/// 前の回（`last`）から `every` 経っていれば、今を前の回にして true。まだなら何もせず false。
fn due(last: &mut Option<Instant>, every: Duration) -> bool {
    if last.is_some_and(|t| t.elapsed() < every) {
        return false;
    }
    *last = Some(Instant::now());
    true
}

fn apply_info(a: &mut AgentView, t: &TerminalInfo) {
    a.address = t.address.clone();
    a.live = t.is_live();
    a.status = t.status.clone();
    a.turn = t.turn;
    a.exit = (!a.live).then(|| AgentExit {
        code: t.exit_code,
        reason: t.reason.clone(),
    });
}

pub fn is_trust_prompt(screen: &str) -> bool {
    screen.contains("trust this folder") && screen.contains("Yes, I trust")
}

/// 画面の確認から作る「確認待ち」の状態の報告の kind（claude 自身の報告と区別する）。
pub const SCREEN_PROMPT_KIND: &str = "screen";

/// 画面に出ている、人間の入力を待つ Claude Code の確認。
#[derive(Debug, PartialEq)]
pub enum ScreenPrompt {
    /// 作業ディレクトリを信頼するかの確認（ccc2 が作業ディレクトリとして渡したものなので、ccc2 が答える）
    Trust,
    /// そのほかの確認（状態の報告が無いので、ccc2 が見つけて人間に知らせる）。中身は何の確認か
    Waiting(String),
}

/// 画面に人間の入力を待つ確認が出ているか。claude は起動の直後の確認（--add-dir の信頼など）では
/// 状態を報告しないので、画面の文字で見分ける（Claude Code 2.1.326 の文で確かめた）。
pub fn screen_prompt(screen: &str) -> Option<ScreenPrompt> {
    if is_trust_prompt(screen) {
        return Some(ScreenPrompt::Trust);
    }
    const ADD_DIR: &str = "Adding a new directory:";
    if let Some(i) = screen.find(ADD_DIR)
        && screen.contains("Yes, add it")
    {
        let dir = screen[i + ADD_DIR.len()..]
            .lines()
            .map(|l| l.trim_matches(|c: char| c.is_whitespace() || "│|╭╮╰╯─".contains(c)))
            .find(|l| !l.is_empty())
            .unwrap_or("");
        return Some(ScreenPrompt::Waiting(format!(
            "足すディレクトリ（--add-dir）を信頼するかの確認: {dir}"
        )));
    }
    if screen.contains("Enter to confirm") && screen.contains("Esc to cancel") {
        return Some(ScreenPrompt::Waiting(
            "Claude Code の確認の画面（Enter で確定・Esc で取り消し）".into(),
        ));
    }
    None
}

/// アカウントの Task Board を開く。開けなければ、落ちずに理由を返す（画面に出す）。
pub(crate) fn open_board(paths: &Paths) -> Result<Board, String> {
    let path = paths.board_db();
    Board::open(&path).map_err(|e| format!("Task Board（{}）を開けません: {e}", path.display()))
}

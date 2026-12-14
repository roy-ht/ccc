//! アカウントの workspace の見張り（暗号化 workspace の段 2〜4。account_ws・docs/ccc2-workspace.md）。
//!
//! - 開け閉めは使い手の数で決める（account_ws::policy）。使い手は、「workspace を使う」の印のある Epic の Agent が動いている間と、
//!   人間が「Finder で開く」（`ccc2 workspace open`・`mount`）で開いている間
//! - 使い手が現れたら開く。keeper shell がログインしたままなら、ログインなしで鍵を取り出す。ログインしていなければ、
//!   画面に「Keeper にログインしてください」と keeper shell の画面を出す（画面がロック中なら出さずに待つ）。
//!   10 分待って来なければやめ、使い手がいったん 0 になるか人間が頼むまで出し直さない
//! - 使い手が 0 になって猶予（既定 30 分）がたてば外す（使っているプロセスがあれば外さず示す）
//! - ハードリミット（Keeper にログインした時刻＋8 時間）・Keeper のセッション切れ・スリープ・ccc2 の終了では、
//!   使い手がいても強制で外し（`hdiutil detach -force`）、使っていた Agent と Task Board に知らせる
//! - 画面のロックでは何も変えない
//! - keeper shell の画面（鍵が出る）は、ログ・会話の記録・ファイルに写さない（画面に出すのはログインを待つ間だけ）

use super::*;
use crate::account_ws::keeper::{self, KeeperSource, Prompt, Term};
use crate::account_ws::key::{KeyError, KmsSource};
use crate::account_ws::policy::{self, Decision, ForceWhy, Users};
use crate::account_ws::{
    Closed, KeySourceConfig, Kind, OpenError, Opened, Request, Ws, describe_users, session_watch,
};

/// ログインを待つ上限。
const LOGIN_WAIT: Duration = Duration::from_secs(600);
/// 使い手を数え、開け閉めを決める間隔。
const CHECK_EVERY: Duration = Duration::from_secs(5);

/// 画面に出す workspace の状態。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WsView {
    pub encrypted: bool,
    pub mounted: bool,
    /// Keeper のログインを待っている（keeper shell の画面を出す）
    pub need_login: bool,
    pub path: String,
    /// 今の使い手
    pub users: Users,
    /// ハードリミットの時刻（Keeper にログインしていなければ None）
    pub hard_deadline_ms: Option<i64>,
    /// Keeper にログインしている（keeper shell が動いていて、ログインした時刻を覚えている）
    pub keeper_login: bool,
    /// 暗号化して Keeper で鍵を取り出す（ログイン・ハードリミットの表示が要る）
    pub keeper: bool,
    /// 使い手が 0 になって閉じる時刻（マウントしていて使い手が 0 のとき）
    pub close_at_ms: Option<i64>,
}

#[derive(Default)]
pub(super) struct WsWatch {
    last_check: Option<Instant>,
    /// Keeper のログインを待っている（いつから）
    pending: Option<Instant>,
    /// 見たスリープの番号
    sleeps: Option<u64>,
    /// ログインの欄を出すのをやめた（10 分待った・人間がやめた）。使い手が 0 になるか、人間が頼むまで出し直さない
    declined: bool,
    /// 開いたら Finder で見せる
    finder: bool,
    /// 直前の使い手（強制で閉じたときに知らせる相手）
    users: Users,
    /// ロック中で、ログインの欄を出さずに待っていることを記録に出した
    said_locked: bool,
    /// 前の回の ccc2 が残した keeper shell を片付けたか
    leftover_done: bool,
    last_busy_log: Option<Instant>,
    last_error_log: Option<Instant>,
    /// 別のスレッドで流している、ふつうの detach（結果を受け取る口と、だれが閉じたか）
    closing: Option<(std::sync::mpsc::Receiver<Result<Closed, String>>, CloseBy)>,
}

/// ふつうに閉じるきっかけ（記録の文を分ける）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CloseBy {
    /// 使い手が 0 になって猶予がたった
    Idle,
    /// 人間の「閉じる」・`ccc2 workspace close`
    Human,
}

/// 実行基盤の端末を keeper shell の口にする。
struct RtTerm<'a>(&'a Client);

impl Term for RtTerm<'_> {
    fn type_line(&mut self, line: &str) -> Result<(), String> {
        self.0
            .send(keeper::TERMINAL, line)
            .map(|_| ())
            .map_err(|e| format!("keeper shell に打ち込めません: {e}"))
    }
    fn screen(&mut self) -> Result<String, String> {
        self.0
            .read(keeper::TERMINAL, 0)
            .map_err(|e| format!("keeper shell の画面を読めません: {e}"))
    }
}

impl Orchestrator {
    pub(super) fn watch_workspace(&mut self) {
        self.end_leftover_keeper();
        let Some(ws) = Ws::for_account(&self.account, &self.paths) else {
            if self.shared().workspace.take().is_some() {
                crate::keep_awake::report_workspace(&self.account.id, vec![]);
            }
            return;
        };
        session_watch::start();
        let n = session_watch::sleeps();
        if self.ws.sleeps.replace(n).is_some_and(|b| b != n) {
            self.force_close(&ws, ForceWhy::Sleep);
            self.ws.last_check = None;
        }
        self.poll_closing(&ws);
        if let Some(r) = ws.take_request() {
            self.handle_request(&ws, r);
            self.ws.last_check = None;
        }
        if let Some(t) = self.ws.pending {
            if t.elapsed() > LOGIN_WAIT {
                self.ws.pending = None;
                self.ws.declined = true;
                ws.set_need_login(false);
                let m = "Keeper のログインを 10 分待ちましたが、ログインされなかったためマウントをやめました";
                ws.record("mount", false, m);
                self.log(m);
                self.hide_keeper_screen();
                self.end_keeper("ログインを待つのをやめた");
            } else {
                self.try_open(&ws);
            }
        }
        if due(&mut self.ws.last_check, CHECK_EVERY) {
            self.decide_workspace(&ws);
        }
    }

    /// 使い手を数え、開け閉めを決めて行う（CHECK_EVERY ごと・頼みを受けたとき）。
    fn decide_workspace(&mut self, ws: &Ws) {
        let now = crate::account_ws::now_ms();
        let mut st = ws.load_state();
        let users = self.workspace_users(st.human);
        let zero = policy::next_zero_since(st.zero_since_ms, &users, now);
        if users.is_empty() {
            // 使い手が抜けたら、やめたログインの欄をまた出せるようにし、待っているログインもやめる
            self.ws.declined = false;
            self.ws.said_locked = false;
            if self.ws.pending.take().is_some() {
                ws.set_need_login(false);
                ws.record(
                    "mount",
                    false,
                    "使い手がいなくなったので、ログインを待つのをやめました",
                );
                self.hide_keeper_screen();
            }
        }
        if st.agents != users.agents || st.zero_since_ms != zero {
            ws.update_state(|s| {
                s.agents = users.agents.clone();
                s.zero_since_ms = zero;
            });
            st.agents = users.agents.clone();
            st.zero_since_ms = zero;
        }
        if users != self.ws.users {
            self.log(format!("workspace の使い手: {}", users.describe()));
        }
        self.ws.users = users.clone();
        crate::keep_awake::report_workspace(&self.account.id, self.ws.users_names());
        let mounted = match ws.is_mounted() {
            Ok(m) => m,
            Err(e) => {
                if due(&mut self.ws.last_error_log, Duration::from_secs(600)) {
                    self.log(format!("workspace の状態を読めません: {e}"));
                }
                return;
            }
        };
        // Keeper のログイン: keeper shell が動いていてプロンプトならログインしている。初めて見た時刻をハードリミットの起点にする
        let mut session_lost = false;
        if self.uses_keeper(ws) && self.ws.pending.is_none() {
            let live = self.agent(keeper::TERMINAL).is_some_and(|a| a.live);
            let prompt = if live { self.keeper_prompt() } else { None };
            match (&prompt, st.login_at_ms) {
                (Some(Prompt::Ready(_)), None) => {
                    st.login_at_ms = Some(now);
                    ws.update_state(|s| s.login_at_ms = Some(now));
                    self.log_login(ws, now);
                }
                (Some(Prompt::NotLoggedIn), Some(_)) | (None, Some(_)) => session_lost = true,
                _ => {}
            }
        }
        let input = policy::Input {
            now_ms: now,
            users,
            mounted,
            login_at_ms: st.login_at_ms,
            hard_ms: (ws.settings.hard_limit_hours.min(24 * 7) * 3_600_000) as i64,
            grace_ms: (ws.settings.grace_min.min(24 * 60) * 60_000) as i64,
            zero_since_ms: zero,
            session_lost,
        };
        let decision = policy::decide(&input);
        // ふつうに閉じている途中（別のスレッドの detach）は、開く・閉じるを決め直さない（終わった次の回に決める）
        if self.ws.closing.is_some() && matches!(decision, Decision::Open | Decision::Close) {
            self.update_ws_view(ws);
            return;
        }
        match decision {
            Decision::Keep => {}
            Decision::Open => self.open_for_users(ws),
            Decision::Close => self.close_idle(ws),
            Decision::Force(why) => self.force_close(ws, why),
            Decision::ForgetLogin(why) => {
                ws.update_state(|s| s.login_at_ms = None);
                self.end_keeper(why.label());
                self.log(format!(
                    "{}のため、Keeper のログインを終えました（次に開くにはログインが要ります）",
                    why.label()
                ));
            }
        }
        if mounted && self.ws.finder && ws.is_mounted().unwrap_or(false) {
            self.ws.finder = false;
            open_in_finder(&ws.mount_point());
        }
        self.update_ws_view(ws);
    }

    fn log_login(&self, ws: &Ws, now: i64) {
        let h = ws.settings.hard_limit_hours;
        if h == 0 {
            self.log("Keeper にログインしました");
        } else {
            self.log(format!(
                "Keeper にログインしました（{h} 時間後〔{}〕に、使い手がいても workspace を強制で閉じます）",
                crate::account_ws::clock_of(now + h as i64 * 3_600_000)
            ));
        }
    }

    /// 画面のボタン（「Finder で開く」「閉じる」）。コマンドの頼みと同じ扱い。
    pub(super) fn workspace_request(&mut self, r: Request) {
        let Some(ws) = Ws::for_account(&self.account, &self.paths) else {
            return;
        };
        self.handle_request(&ws, r);
        self.ws.last_check = None;
        self.watch_workspace();
    }

    /// 人間の頼み（コマンド・画面のボタン）。
    fn handle_request(&mut self, ws: &Ws, r: Request) {
        match r {
            Request::Open | Request::Finder => {
                ws.update_state(|s| s.human = true);
                self.ws.declined = false;
                self.ws.finder |= r == Request::Finder;
                self.log("人間が workspace を開きました（人間を使い手として数えます）");
                // 暗号化しない・マウント済みは、すぐに結果を返す（コマンドが待っている）
                if ws.is_mounted().unwrap_or(false) {
                    ws.touch();
                    ws.record("mount", true, "workspace はマウントしています");
                    if std::mem::take(&mut self.ws.finder) {
                        open_in_finder(&ws.mount_point());
                    }
                }
            }
            Request::Close => {
                ws.update_state(|s| s.human = false);
                let agents = self.workspace_users(false).agents;
                if !agents.is_empty() {
                    let m = format!(
                        "人間の分は閉じましたが、Agent（{}）が使っているので workspace は開いたままです（使い終えて {} 分で閉じます。強制は --force）",
                        agents.join("・"),
                        ws.settings.grace_min
                    );
                    ws.record("umount", false, m.clone());
                    self.log(m);
                    return;
                }
                self.close_in_background(ws, CloseBy::Human);
            }
            Request::ForceClose => self.force_close(ws, ForceWhy::Human),
        }
    }

    /// 使い手が現れたので開く。
    fn open_for_users(&mut self, ws: &Ws) {
        if self.ws.pending.is_some() || self.ws.declined {
            return;
        }
        if !self.uses_keeper(ws) {
            self.ws.pending = Some(Instant::now());
            self.try_open(ws);
            // 失敗したら（KMS は口だけ）出し続けない
            if ws.load_state().last.is_some_and(|o| !o.ok) {
                self.ws.declined = true;
            }
            return;
        }
        let logged_in = self.agent(keeper::TERMINAL).is_some_and(|a| a.live)
            && matches!(self.keeper_prompt(), Some(Prompt::Ready(_)));
        // ロック中は人間がいないので、ログインの欄を出さずに待つ（Agent には workspace が無いように見える）
        if !logged_in && session_watch::screen_locked() {
            if !std::mem::replace(&mut self.ws.said_locked, true) {
                self.log("workspace の使い手がいますが、画面がロック中なので Keeper のログインを出さずに待ちます");
            }
            return;
        }
        self.ws.said_locked = false;
        self.ws.pending = Some(Instant::now());
        self.try_open(ws);
    }

    /// 使い手が 0 になって猶予がたったので外す。
    fn close_idle(&mut self, ws: &Ws) {
        self.close_in_background(ws, CloseBy::Idle);
    }

    /// ふつうに閉じる（`hdiutil detach`。-force なし）を別のスレッドで流す。書いた直後などに十数秒かかることがあり
    /// （docs/ccc2-workspace.md 2.6）、その間も画面・配達・開け閉めの判定を止めないため。結果は `poll_closing` で受け取る。
    /// 強制で閉じる（-force）は待ってやり直さないので、その場で行う（スリープ・終了は待ってから進むため）。
    fn close_in_background(&mut self, ws: &Ws, by: CloseBy) {
        if self.ws.closing.is_some() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let w = ws.clone();
        let spawned = std::thread::Builder::new()
            .name("ccc2-workspace-detach".into())
            .spawn(move || {
                let _ = tx.send(w.close(false));
            });
        match spawned {
            Ok(_) => self.ws.closing = Some((rx, by)),
            Err(e) => self.log(format!("workspace を外すスレッドを起こせません: {e}")),
        }
    }

    /// 別のスレッドで流した detach の結果を受け取り、記録に出す。
    fn poll_closing(&mut self, ws: &Ws) {
        let Some((rx, by)) = self.ws.closing.as_ref() else {
            return;
        };
        let by = *by;
        let r = match rx.try_recv() {
            Ok(r) => r,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err("workspace を外すスレッドが結果を返さずに終わりました".into())
            }
        };
        self.ws.closing = None;
        self.ws.last_check = None;
        let took = ws.load_state().stats.last_detach_ms as f64 / 1000.0;
        match (by, r) {
            (CloseBy::Idle, Ok(Closed::Unmounted)) => {
                let m = format!(
                    "使い手が 0 になって {} 分たったので、workspace を外しました（detach {took:.1} 秒）",
                    ws.settings.grace_min
                );
                ws.record("auto-umount", true, m.clone());
                self.log(m);
            }
            (CloseBy::Human, Ok(Closed::Unmounted)) => {
                ws.record("umount", true, "人間が閉じました");
                self.log(format!(
                    "人間が workspace を閉じました（detach {took:.1} 秒）"
                ));
            }
            (CloseBy::Human, Ok(Closed::NotMounted)) => {
                ws.record("umount", true, "マウントしていません")
            }
            (CloseBy::Human, Ok(Closed::Plain)) => ws.record(
                "umount",
                true,
                "暗号化しない workspace（B）なので、外すものはありません",
            ),
            (CloseBy::Human, Ok(Closed::Busy(u))) => {
                let m = format!(
                    "使っているプロセスがあるので外しません: {}（終えてからもう一度。強制するなら --force）",
                    describe_users(&u)
                );
                ws.record("umount", false, m.clone());
                self.log(m);
            }
            (CloseBy::Human, Err(e)) => {
                ws.record("umount", false, e.clone());
                self.log(e);
            }
            (CloseBy::Idle, Ok(Closed::Busy(u))) => {
                if due(&mut self.ws.last_busy_log, Duration::from_secs(600)) {
                    self.log(format!(
                        "workspace を外す時間ですが、使っているプロセスがあるため外しません: {}",
                        describe_users(&u)
                    ));
                }
            }
            (CloseBy::Idle, Err(e)) => {
                if due(&mut self.ws.last_busy_log, Duration::from_secs(600)) {
                    self.log(format!("workspace を外せません: {e}"));
                }
            }
            (CloseBy::Idle, Ok(_)) => {}
        }
        self.update_ws_view(ws);
    }

    /// 使い手がいても強制で外す。使っていた Agent に知らせ、Task Board の記録にも出す。
    pub(super) fn force_close(&mut self, ws: &Ws, why: ForceWhy) {
        if self.ws.pending.take().is_some() {
            ws.set_need_login(false);
        }
        self.hide_keeper_screen();
        if why.ends_login() {
            self.end_keeper(why.label());
        }
        ws.update_state(|s| {
            s.human = false;
            if why.ends_login() {
                s.login_at_ms = None;
            }
        });
        let closed = match ws.close(true) {
            Ok(Closed::Unmounted) => true,
            Ok(_) => false,
            Err(e) => {
                self.log(format!(
                    "{}のときに workspace を外せません: {e}",
                    why.label()
                ));
                false
            }
        };
        // スリープの直前の処理（account_ws::close_all）が先に外していることがある。そのときも使い手には知らせる
        let users = std::mem::take(&mut self.ws.users);
        if !closed && users.agents.is_empty() {
            return;
        }
        let m = format!("{}のため、workspace を強制で閉じました", why.label());
        ws.record("force-umount", true, m.clone());
        self.log(format!("{m}（使い手: {}）", users.describe()));
        let again = if why.ends_login() {
            "再び開くには人間の Keeper のログインが要ります（使い手がいれば ccc2 の画面にログインの欄を出します）"
        } else {
            "人間がまた開くまで使えません"
        };
        for agent in &users.agents {
            let text = format!(
                "[ccc] workspace（{}）を、{}のため強制で閉じました。{again}。workspace の中を使う作業はいったん止め、開くまで待つか、workspace を使わない作業を続けてください。開いたかは `ccc2 workspace status` で確かめられます。",
                ws.mount_point().display(),
                why.label()
            );
            self.check(self.board.enqueue(agent, &text));
            if let Some(id) = launch::epic_id_of_agent(agent) {
                self.post(crate::msg::ccc_msg(
                    Some(id),
                    MessageKind::System,
                    format!(
                        "workspace を{}のため強制で閉じ、Epic Agent に知らせました（{again}）",
                        why.label()
                    ),
                ));
            }
        }
    }

    /// 画面に出していた keeper shell の画面を捨て、ログイン待ちの表示（読み直しの頼み）を止める。
    fn hide_keeper_screen(&self) {
        let mut s = self.shared();
        if let Some(w) = s.workspace.as_mut() {
            w.need_login = false;
        }
        if let Some(a) = s.agents.get_mut(keeper::TERMINAL) {
            if let Some(t) = a.screen.take() {
                crate::account_ws::key::wipe_string(t);
            }
            if let Some(t) = a.styled.take() {
                crate::account_ws::key::wipe_string(t);
            }
        }
    }

    /// 画面のボタン: マウントをやめ、keeper shell を終える。
    pub(super) fn cancel_workspace_mount(&mut self) {
        let Some(ws) = Ws::for_account(&self.account, &self.paths) else {
            return;
        };
        if self.ws.pending.take().is_some() {
            ws.set_need_login(false);
            ws.record("mount", false, "人間がマウントをやめました");
        }
        // 使い手がいったん 0 になるか、人間が頼むまで、ログインの欄を出し直さない
        self.ws.declined = true;
        self.hide_keeper_screen();
        self.end_keeper("人間がマウントをやめた");
        self.update_ws_view(&ws);
    }

    fn update_ws_view(&self, ws: &Ws) {
        let st = ws.load_state();
        let keeper = self.uses_keeper(ws);
        let mounted = ws.is_mounted().unwrap_or(false);
        let grace = (ws.settings.grace_min * 60_000) as i64;
        let v = WsView {
            encrypted: ws.kind == Kind::Encrypted,
            mounted,
            need_login: self.ws.pending.is_some() && st.need_login,
            path: ws.mount_point().display().to_string(),
            users: self.ws.users.clone(),
            hard_deadline_ms: policy::hard_deadline(
                st.login_at_ms,
                (ws.settings.hard_limit_hours * 3_600_000) as i64,
            ),
            keeper_login: keeper
                && st.login_at_ms.is_some()
                && self.agent(keeper::TERMINAL).is_some_and(|a| a.live),
            keeper,
            close_at_ms: st
                .zero_since_ms
                .filter(|_| mounted && ws.kind == Kind::Encrypted)
                .map(|t| t + grace),
        };
        self.shared().workspace = Some(v);
    }

    /// 暗号化して Keeper で鍵を取り出すか（ログイン・ハードリミット・セッション切れを見るか）。
    fn uses_keeper(&self, ws: &Ws) -> bool {
        ws.kind == Kind::Encrypted
            && matches!(ws.settings.key_source, KeySourceConfig::Keeper { .. })
    }

    /// keeper shell の入力の行（読めなければ None）。読んだ画面は keeper.rs が捨てる。
    fn keeper_prompt(&mut self) -> Option<Prompt> {
        let c = self.connect()?;
        KeeperSource::new(RtTerm(&c)).prompt().ok()
    }

    /// 今の使い手: 「workspace を使う」の印のある、実行中の Epic の Agent が動いている間（keep_awake::busy_agents と同じ数え方。
    /// 相談・確認待ち・人間の答え待ちは数えない）と、人間（`human`）。
    fn workspace_users(&self, human: bool) -> Users {
        let held = self.board.held_agents().unwrap_or_default();
        // 共有の状態の鍵を持ったまま Task Board を読まないよう、先にエージェントの状態だけで絞る
        let candidates = crate::keep_awake::busy_agents(&self.shared().agents, &held, |_| true);
        let agents = candidates
            .into_iter()
            .filter(|n| {
                launch::epic_id_of_agent(n).is_some_and(|id| {
                    self.board
                        .get_epic(id)
                        .is_ok_and(|e| e.workspace && e.state == EpicState::Running)
                })
            })
            .collect();
        Users { agents, human }
    }

    fn try_open(&mut self, ws: &Ws) {
        let r = match (&ws.kind, &ws.settings.key_source) {
            (Kind::Plain, _) => ws.open(None),
            (Kind::Encrypted, KeySourceConfig::Kms { .. }) => ws.open(Some(&mut KmsSource)),
            (Kind::Encrypted, KeySourceConfig::Keeper { .. })
                if ws.is_mounted().unwrap_or(false) =>
            {
                ws.open(None)
            }
            (Kind::Encrypted, KeySourceConfig::Keeper { command, .. }) => {
                let Some(c) = self.connect() else {
                    return;
                };
                if !self.agent(keeper::TERMINAL).is_some_and(|a| a.live) {
                    let cmd = command.clone();
                    if let Err(e) = self.start_keeper(&c, cmd.as_deref()) {
                        self.ws.pending = None;
                        ws.set_need_login(false);
                        ws.record("mount", false, e.clone());
                        self.log(e);
                        return;
                    }
                    self.wait_login(ws);
                    return;
                }
                let mut src = KeeperSource::new(RtTerm(&c));
                match src.prompt() {
                    Ok(Prompt::Ready(_)) => {}
                    _ => {
                        self.wait_login(ws);
                        return;
                    }
                }
                // 鍵が画面に出る前に、画面の読み直し（ログインを待つ間の表示）を止め、読んだ画面を捨てる
                self.hide_keeper_screen();
                let r = ws.open(Some(&mut src));
                self.hide_keeper_screen();
                r
            }
        };
        match r {
            Ok(o) => {
                self.ws.pending = None;
                ws.set_need_login(false);
                let m = match o {
                    Opened::Created => "workspace を作ってマウントしました",
                    Opened::Mounted => "workspace をマウントしました",
                    Opened::Already => "workspace はマウントしています",
                };
                ws.record("mount", true, m);
                self.log(m);
                // ログインを待って開いたときは、ここでログインの時刻（ハードリミットの起点）を覚える
                if self.uses_keeper(ws) && ws.load_state().login_at_ms.is_none() {
                    let now = crate::account_ws::now_ms();
                    ws.update_state(|s| s.login_at_ms = Some(now));
                    self.log_login(ws, now);
                }
                if std::mem::take(&mut self.ws.finder) {
                    open_in_finder(&ws.mount_point());
                }
            }
            Err(OpenError::Key(KeyError::NeedLogin)) => {
                // 鍵を取り出そうとしてセッション切れが分かった: ログインの時刻を忘れ、ログインからやり直す
                ws.update_state(|s| s.login_at_ms = None);
                self.wait_login(ws)
            }
            Err(OpenError::Key(KeyError::NotYet)) => self.wait_login(ws),
            Err(e) => {
                self.ws.pending = None;
                ws.set_need_login(false);
                let m = format!("workspace をマウントできません: {e}");
                ws.record("mount", false, m.clone());
                self.log(m);
            }
        }
        self.update_ws_view(ws);
    }

    fn wait_login(&mut self, ws: &Ws) {
        if !ws.load_state().need_login {
            ws.set_need_login(true);
            self.log(
                "Keeper にログインしてください（workspace のマウントを待っています。画面の Keeper の欄で SSO のログインをすると、続けてマウントします）",
            );
        }
        self.update_ws_view(ws);
    }

    /// keeper shell を実行基盤の端末で起こす（sandbox の外。Keeper の設定を読むため）。
    fn start_keeper(&mut self, c: &Client, command: Option<&str>) -> Result<(), String> {
        let path = launch::agent_path(&self.account, &self.paths);
        let bin = match command {
            Some(p) => std::path::PathBuf::from(p),
            None => ccc2_rt::which_in("keeper", std::ffi::OsStr::new(&path)).ok_or(
                "Keeper Commander（keeper）が見つかりません。入れるか、config.json の workspace.key_source.command に場所を書いてください",
            )?,
        };
        let dir = self.paths.main_dir();
        let _ = ccc2_perm::create_dir_all(&dir);
        let mut req = ccc2_rt::RunRequest {
            argv: vec![bin.display().to_string(), "shell".into()],
            name: Some(keeper::TERMINAL.into()),
            cwd: Some(dir.display().to_string()),
            no_parent: true,
            no_notify: true,
            size: Some(ccc2_rt::Size {
                cols: 200,
                rows: 30,
            }),
            ..Default::default()
        };
        req.env.insert("PATH".into(), path);
        let _ = c.rm(keeper::TERMINAL);
        let info = c
            .run(&req)
            .map_err(|e| format!("keeper shell を起動できません: {e}"))?;
        self.names
            .insert(info.address.clone(), keeper::TERMINAL.into());
        {
            let mut s = self.shared();
            let a = s.agents.entry(keeper::TERMINAL.into()).or_default();
            apply_info(a, &info);
            a.screen = None;
            a.styled = None;
        }
        self.log("keeper shell を起動しました");
        Ok(())
    }

    /// keeper shell を終える（ハードリミット・セッション切れ・スリープ・終了・ログインをやめたとき）。
    pub(super) fn end_keeper(&mut self, why: &str) {
        if !self.agent(keeper::TERMINAL).is_some_and(|a| a.live) {
            return;
        }
        if let Some(c) = self.connect() {
            let _ = c.kill(keeper::TERMINAL);
            let _ = c.rm(keeper::TERMINAL);
        }
        {
            let mut s = self.shared();
            if let Some(a) = s.agents.get_mut(keeper::TERMINAL) {
                a.live = false;
                a.screen = None;
                a.styled = None;
            }
        }
        self.log(format!("{why}のため、keeper shell を終えました"));
    }

    /// 前の回の ccc2 が残した keeper shell（落ちたときなど）を、つながった最初の回に終える。
    fn end_leftover_keeper(&mut self) {
        if self.ws.leftover_done {
            return;
        }
        let Some(c) = self.client.clone() else {
            return;
        };
        self.ws.leftover_done = true;
        if c.get(keeper::TERMINAL).is_ok_and(|t| t.is_live()) {
            let _ = c.kill(keeper::TERMINAL);
            self.log("前の回の keeper shell が残っていたので終えました");
        }
        let _ = c.rm(keeper::TERMINAL);
    }

    /// オーケストレーターを終えるとき（ccc2 の終了・アカウントの画面を閉じたとき）: keeper shell を終え、強制で外す。
    pub(super) fn shutdown_workspace(&mut self) {
        if let Some(ws) = Ws::for_account(&self.account, &self.paths) {
            self.force_close(&ws, ForceWhy::Quit);
        } else {
            self.end_keeper(ForceWhy::Quit.label());
        }
        crate::keep_awake::report_workspace(&self.account.id, vec![]);
    }
}

impl WsWatch {
    /// スリープの止め（keep_awake）に渡す使い手の名前。
    fn users_names(&self) -> Vec<String> {
        let mut v = self.users.agents.clone();
        if self.users.human {
            v.push("人間".into());
        }
        v
    }
}

/// Finder で開く（本体は sandbox の外。マウント先は -nobrowse なのでサイドバーには出ない）。
fn open_in_finder(p: &std::path::Path) {
    let _ = std::process::Command::new("/usr/bin/open")
        .arg(p)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

//! workspace の開け閉めの決め方（段 3・4。docs/ccc2-workspace.md 3 章）。
//!
//! 開いているのは、次のすべてが成り立つ間だけ（セマフォのように、使い手の数で決める）:
//! - 使い手が 1 人以上いる。使い手は、印のある Epic の Agent が動いている間と、人間が「Finder で開く」で開いている間
//! - ハードリミットの時刻（Keeper にログインした時刻＋8 時間）を過ぎていない
//! - Keeper のセッションが生きている（暗号化して Keeper で鍵を取り出すとき）
//! - ccc2 が動いていて、スリープしていない（この 2 つは出来事で閉じる。orchestrator/workspace.rs・account_ws::close_all）
//!
//! 画面のロックはきっかけにしない。ここは時刻と数だけで決める純粋な関数（テストしやすいように）。

/// 今の使い手。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Users {
    /// 動いている、印のある Epic の Agent（`epic-<ID>`。名前の順）
    pub agents: Vec<String>,
    /// 人間が「Finder で開く」（`ccc2 workspace open`・`mount`）で開いている
    pub human: bool,
}

impl Users {
    pub fn count(&self) -> usize {
        self.agents.len() + usize::from(self.human)
    }
    pub fn is_empty(&self) -> bool {
        self.count() == 0
    }
    /// 表示（「人間・epic-3・epic-5」。いなければ「なし」）。
    pub fn describe(&self) -> String {
        let mut v: Vec<&str> = vec![];
        if self.human {
            v.push("人間");
        }
        v.extend(self.agents.iter().map(String::as_str));
        if v.is_empty() {
            "なし".into()
        } else {
            v.join("・")
        }
    }
}

/// 強制的に閉じる理由（`hdiutil detach -force`。使い手がいても閉じ、使っていた Agent に知らせる）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForceWhy {
    /// Keeper にログインした時刻＋ハードリミットに達した（keeper shell も終える）
    HardLimit,
    /// Keeper のセッションが切れた（keeper shell が終わった・ログインしていない画面に戻った）
    SessionLost,
    Sleep,
    Quit,
    /// 人間が強制で閉じた（`ccc2 workspace close --force`）
    Human,
}

impl ForceWhy {
    pub fn label(self) -> &'static str {
        match self {
            ForceWhy::HardLimit => "ハードリミット（Keeper へのログインからの上限の時間）",
            ForceWhy::SessionLost => "Keeper のセッションが切れたこと",
            ForceWhy::Sleep => "スリープ",
            ForceWhy::Quit => "ccc2 の終了",
            ForceWhy::Human => "人間の操作（強制で閉じる）",
        }
    }
    /// 次に開くのに、Keeper へのログインからやり直しが要るか（keeper shell を終える）。人間の操作では終えない
    pub fn ends_login(self) -> bool {
        !matches!(self, ForceWhy::Human)
    }
}

/// 決めるのに要るもの。
#[derive(Debug, Clone, Default)]
pub struct Input {
    pub now_ms: i64,
    pub users: Users,
    pub mounted: bool,
    /// Keeper にログインした時刻（ログインしていなければ None）
    pub login_at_ms: Option<i64>,
    /// ハードリミット（ミリ秒。0 なら無し）
    pub hard_ms: i64,
    /// 使い手が 0 になってから閉じるまで（ミリ秒）
    pub grace_ms: i64,
    /// 使い手が 0 になった時刻（いれば None）
    pub zero_since_ms: Option<i64>,
    /// ログインしていたのに、keeper shell が終わった・ログインしていない画面に戻った
    pub session_lost: bool,
}

/// 決めたこと。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// 何もしない
    Keep,
    /// 開く（Keeper のセッションが生きていればログインなしで。切れていればログインの欄を出す）
    Open,
    /// 使い手が 0 になって猶予がたったので、ふつうに閉じる（使っているプロセスがあれば閉じない）
    Close,
    /// 強制的に閉じる
    Force(ForceWhy),
    /// ログインの記録だけを消す（閉じているときにセッションが切れた・ハードリミットが来た）
    ForgetLogin(ForceWhy),
}

/// ハードリミットの時刻（ログインしていなければ None）。
pub fn hard_deadline(login_at_ms: Option<i64>, hard_ms: i64) -> Option<i64> {
    login_at_ms.filter(|_| hard_ms > 0).map(|t| t + hard_ms)
}

pub fn decide(i: &Input) -> Decision {
    let hard = hard_deadline(i.login_at_ms, i.hard_ms).is_some_and(|d| i.now_ms >= d);
    for (hit, why) in [
        (hard, ForceWhy::HardLimit),
        (i.session_lost, ForceWhy::SessionLost),
    ] {
        if hit {
            return if i.mounted {
                Decision::Force(why)
            } else {
                Decision::ForgetLogin(why)
            };
        }
    }
    if !i.users.is_empty() {
        return if i.mounted {
            Decision::Keep
        } else {
            Decision::Open
        };
    }
    match i.zero_since_ms {
        Some(t) if i.mounted && i.now_ms - t >= i.grace_ms => Decision::Close,
        _ => Decision::Keep,
    }
}

/// 使い手の数の移り変わりから、0 になった時刻を更新する（いれば None、0 になった瞬間の時刻を覚える）。
pub fn next_zero_since(prev: Option<i64>, users: &Users, now_ms: i64) -> Option<i64> {
    if users.is_empty() {
        Some(prev.unwrap_or(now_ms))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: i64 = 60_000;
    const HOUR: i64 = 60 * MIN;

    fn agent(n: &str) -> Users {
        Users {
            agents: vec![n.into()],
            human: false,
        }
    }
    fn base() -> Input {
        Input {
            now_ms: 10 * HOUR,
            hard_ms: 8 * HOUR,
            grace_ms: 30 * MIN,
            login_at_ms: Some(9 * HOUR),
            ..Default::default()
        }
    }

    #[test]
    fn a_user_appearing_opens_and_keeps_it_open() {
        let mut i = base();
        i.users = agent("epic-3");
        assert_eq!(decide(&i), Decision::Open);
        i.mounted = true;
        assert_eq!(decide(&i), Decision::Keep);
        i.users = Users {
            agents: vec![],
            human: true,
        };
        assert_eq!(decide(&i), Decision::Keep);
        // 閉じていて使い手がいなければ開かない
        i.users = Users::default();
        i.mounted = false;
        assert_eq!(decide(&i), Decision::Keep);
    }

    #[test]
    fn closes_30_minutes_after_the_last_user_leaves() {
        let mut i = base();
        i.mounted = true;
        let mut zero = None;
        // 使い手がいる間は 0 の時刻を持たない
        zero = next_zero_since(zero, &agent("epic-3"), i.now_ms);
        assert_eq!(zero, None);
        // 抜けた瞬間を覚え、後の回でも変えない
        zero = next_zero_since(zero, &Users::default(), i.now_ms);
        assert_eq!(zero, Some(10 * HOUR));
        zero = next_zero_since(zero, &Users::default(), i.now_ms + 5 * MIN);
        assert_eq!(zero, Some(10 * HOUR));
        i.zero_since_ms = zero;
        i.now_ms += 29 * MIN;
        assert_eq!(decide(&i), Decision::Keep);
        i.now_ms += MIN;
        assert_eq!(decide(&i), Decision::Close);
        // 途中で使い手が戻れば数え直す
        assert_eq!(next_zero_since(zero, &agent("epic-4"), i.now_ms), None);
    }

    #[test]
    fn hard_limit_forces_close_even_with_users() {
        let mut i = base();
        i.mounted = true;
        i.users = Users {
            agents: vec!["epic-3".into()],
            human: true,
        };
        i.now_ms = 9 * HOUR + 8 * HOUR - 1;
        assert_eq!(decide(&i), Decision::Keep);
        i.now_ms += 1;
        assert_eq!(decide(&i), Decision::Force(ForceWhy::HardLimit));
        // 閉じていればログインの記録だけ消す（次に開くにはログインが要る）
        i.mounted = false;
        assert_eq!(decide(&i), Decision::ForgetLogin(ForceWhy::HardLimit));
        // ハードリミット 0 は無し
        i.hard_ms = 0;
        i.mounted = true;
        assert_eq!(hard_deadline(i.login_at_ms, 0), None);
        assert_eq!(decide(&i), Decision::Keep);
    }

    #[test]
    fn lost_keeper_session_forces_close() {
        let mut i = base();
        i.mounted = true;
        i.users = agent("epic-3");
        i.session_lost = true;
        assert_eq!(decide(&i), Decision::Force(ForceWhy::SessionLost));
        i.mounted = false;
        assert_eq!(decide(&i), Decision::ForgetLogin(ForceWhy::SessionLost));
    }

    #[test]
    fn users_are_described_and_counted() {
        let u = Users {
            agents: vec!["epic-3".into(), "epic-5".into()],
            human: true,
        };
        assert_eq!(u.count(), 3);
        assert_eq!(u.describe(), "人間・epic-3・epic-5");
        assert_eq!(Users::default().describe(), "なし");
    }
}

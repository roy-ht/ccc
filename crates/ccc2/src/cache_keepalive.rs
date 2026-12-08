//! 止まっている間も、プロンプトのキャッシュ（保持 1 時間）を切らさない（docs/ccc2-cache-keepalive.md）。
//!
//! Main session・Epic Agent が入力待ちのまま 50 分たったら、短い入力（`PROMPT`）を 1 回送る。
//! キャッシュは最後に読んだ時から 1 時間で切れるので、読む要求が 1 回起きれば時計が延びる。
//! 最後の本物の入力（keepalive 以外で動いた回）から上限（既定 12 時間）まで続ける。
//!
//! ここは時刻を引数で受け取る判断だけを置く（送る・状態を読むのはオーケストレーター）。

use std::collections::HashMap;
use std::time::{Duration, Instant};

/// 送る入力。役割の説明で「道具を使わず ok とだけ返す」と決めてある。会話の取り込みでもこの印で見分ける。
pub const PROMPT: &str = ccc2_board::chat::KEEPALIVE_PROMPT;

/// 最後に動いてから、送るまでの時間。要求の時刻での境はほぼ 60 分で、ccc2 は応答の終わりから数えるので余裕をとる。
pub const EVERY: Duration = Duration::from_secs(50 * 60);

/// 最後に動いてからこれを過ぎたら、キャッシュは切れたとみなして送らない（送ると書き直しを自分で起こす）。
pub const GIVE_UP: Duration = Duration::from_secs(58 * 60);

/// 送ってから、エージェントが動いたのを見るまでの待ち。過ぎたら失敗とみなし、次の本物の入力まで送らない。
pub const CONFIRM: Duration = Duration::from_secs(10 * 60);

/// エージェントの今の様子（オーケストレーターが状態から作る）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seen {
    /// 作業中（`working`）
    pub working: bool,
    /// ターンを終えた回数（実行基盤の `turn`。変われば、その間に動いた）
    pub turn: Option<u64>,
    /// 送ってよい状態か（入力待ち・裏の作業なし・確認の画面なし・止めていない・Epic の状態・設定）
    pub eligible: bool,
}

#[derive(Debug, Clone)]
struct Track {
    /// 最後に動いたのを見た時刻（作業中・ターンの終わり。keepalive の回も含む）
    active_at: Instant,
    /// 最後の本物の入力で動いた時刻（keepalive の回を除く）
    real_at: Instant,
    turn: Option<u64>,
    /// 送って、その回が終わるのを待っている
    pending: Option<Pending>,
    /// 次の本物の入力まで送らない
    stopped: bool,
    /// 本物の入力の後に送った回数
    sent: u32,
}

#[derive(Debug, Clone, Copy)]
struct Pending {
    /// 送った時刻
    at: Instant,
    /// 送った時のターンの数（変われば keepalive の回が終わった）
    turn: Option<u64>,
    /// 作業中を見た（keepalive の回が始まった）
    started: bool,
}

/// 判断の結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// 送る（本物の入力の後の何回目か）
    Send { nth: u32 },
    /// 送ったのに動かなかった（次の本物の入力まで止める）
    Failed,
    /// 最後に動いてから時間が過ぎすぎた（キャッシュは切れた。次の本物の入力まで止める）
    Expired,
}

/// エージェントごとの台帳。
#[derive(Debug, Default)]
pub struct Book {
    agents: HashMap<String, Track>,
}

impl Book {
    /// エージェントの様子を見て、送るかを決める（`cap`: 最後の本物の入力からの上限）。
    /// 返り値が `Send` なら送ってみて、送れたら `sent`、送れなかったら何もしない（次に送り直す）。
    pub fn observe(
        &mut self,
        name: &str,
        seen: Seen,
        cap: Duration,
        now: Instant,
    ) -> Option<Event> {
        let t = self
            .agents
            .entry(name.to_string())
            .or_insert_with(|| Track {
                // ccc2 を起動し直したときなどは、いつ動いたか分からないので、最初に見た時から数える
                active_at: now,
                real_at: now,
                turn: seen.turn,
                pending: None,
                stopped: false,
                sent: 0,
            });
        let moved = seen.working || (seen.turn.is_some() && seen.turn != t.turn);
        t.turn = seen.turn;
        if let Some(p) = t.pending.as_mut() {
            if moved {
                // keepalive の回（作業中の間と、ターンの終わり）。本物の入力には数えない
                t.active_at = now;
                if seen.turn != p.turn {
                    t.pending = None;
                } else {
                    p.started = true;
                }
                return None;
            }
            if !p.started && now.duration_since(p.at) >= CONFIRM {
                t.pending = None;
                t.stopped = true;
                return Some(Event::Failed);
            }
            return None;
        }
        if moved {
            // keepalive を待っていない間に動いた = 本物の入力
            t.active_at = now;
            t.real_at = now;
            t.sent = 0;
            t.stopped = false;
            return None;
        }
        if t.stopped || !seen.eligible || cap.is_zero() {
            return None;
        }
        let idle = now.duration_since(t.active_at);
        if idle < EVERY {
            return None;
        }
        if idle >= GIVE_UP {
            t.stopped = true;
            return Some(Event::Expired);
        }
        if now.duration_since(t.real_at) > cap {
            return None;
        }
        Some(Event::Send { nth: t.sent + 1 })
    }

    /// 送れた。
    pub fn sent(&mut self, name: &str, now: Instant) {
        if let Some(t) = self.agents.get_mut(name) {
            t.pending = Some(Pending {
                at: now,
                turn: t.turn,
                started: false,
            });
            t.sent += 1;
        }
    }

    /// 端末が終わった・対象から外れたエージェントを忘れる。
    pub fn forget(&mut self, name: &str) {
        self.agents.remove(name);
    }

    /// 覚えているエージェント。
    pub fn names(&self) -> Vec<String> {
        self.agents.keys().cloned().collect()
    }
}

/// 上限（時間）。設定が OFF・0 なら 0。
pub fn cap_of(enabled: bool, hours: u64) -> Duration {
    if enabled {
        Duration::from_secs(hours * 3600)
    } else {
        Duration::ZERO
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAP: Duration = Duration::from_secs(12 * 3600);
    const MIN: Duration = Duration::from_secs(60);

    fn idle(turn: u64) -> Seen {
        Seen {
            working: false,
            turn: Some(turn),
            eligible: true,
        }
    }

    fn working(turn: u64) -> Seen {
        Seen {
            working: true,
            turn: Some(turn),
            eligible: true,
        }
    }

    #[test]
    fn sends_after_fifty_minutes_idle_and_again_after_each_keepalive_turn() {
        let mut b = Book::default();
        let t0 = Instant::now();
        assert_eq!(b.observe("main", working(1), CAP, t0), None);
        assert_eq!(b.observe("main", idle(2), CAP, t0 + MIN), None);
        assert_eq!(b.observe("main", idle(2), CAP, t0 + 50 * MIN), None);
        assert_eq!(
            b.observe("main", idle(2), CAP, t0 + 51 * MIN),
            Some(Event::Send { nth: 1 })
        );
        b.sent("main", t0 + 51 * MIN);
        // 返事の回（ターンが進む）は本物の入力ではない
        assert_eq!(b.observe("main", idle(3), CAP, t0 + 52 * MIN), None);
        assert_eq!(b.observe("main", idle(3), CAP, t0 + 101 * MIN), None);
        assert_eq!(
            b.observe("main", idle(3), CAP, t0 + 102 * MIN),
            Some(Event::Send { nth: 2 })
        );
    }

    #[test]
    fn a_keepalive_turn_seen_working_over_several_looks_is_not_a_real_input() {
        let mut b = Book::default();
        let t0 = Instant::now();
        b.observe("main", idle(1), CAP, t0);
        assert_eq!(
            b.observe("main", idle(1), CAP, t0 + 50 * MIN),
            Some(Event::Send { nth: 1 })
        );
        b.sent("main", t0 + 50 * MIN);
        let s = Duration::from_secs(2);
        b.observe("main", working(1), CAP, t0 + 50 * MIN + s);
        b.observe("main", working(1), CAP, t0 + 50 * MIN + 2 * s);
        b.observe("main", idle(2), CAP, t0 + 50 * MIN + 3 * s);
        // 2 回目は nth: 2（本物の入力で数え直していない）
        assert_eq!(
            b.observe("main", idle(2), CAP, t0 + 101 * MIN),
            Some(Event::Send { nth: 2 })
        );
    }

    #[test]
    fn stops_at_the_cap_counted_from_the_last_real_input() {
        let mut b = Book::default();
        let t0 = Instant::now();
        let cap = Duration::from_secs(2 * 3600);
        b.observe("epic-1", idle(1), cap, t0);
        let mut now = t0;
        let mut sent = 0;
        let mut turn = 1;
        for _ in 0..(5 * 60) {
            now += MIN;
            if let Some(Event::Send { .. }) = b.observe("epic-1", idle(turn), cap, now) {
                b.sent("epic-1", now);
                sent += 1;
                turn += 1; // 返事の回
                b.observe("epic-1", idle(turn), cap, now + Duration::from_secs(5));
            }
        }
        // 50・100 分（120 分を超える 150 分は送らない）
        assert_eq!(sent, 2);
        // 本物の入力が来たら数え直す
        now += MIN;
        b.observe("epic-1", working(turn), cap, now);
        b.observe("epic-1", idle(turn + 1), cap, now + MIN);
        assert_eq!(
            b.observe("epic-1", idle(turn + 1), cap, now + 51 * MIN),
            Some(Event::Send { nth: 1 })
        );
    }

    #[test]
    fn does_not_send_while_not_eligible_and_gives_up_once_the_cache_is_gone() {
        let mut b = Book::default();
        let t0 = Instant::now();
        let held = Seen {
            eligible: false,
            ..idle(1)
        };
        b.observe("epic-2", held, CAP, t0);
        assert_eq!(b.observe("epic-2", held, CAP, t0 + 55 * MIN), None);
        // 58 分を過ぎてから送れるようになっても、もう切れているので送らない
        assert_eq!(
            b.observe("epic-2", idle(1), CAP, t0 + 59 * MIN),
            Some(Event::Expired)
        );
        assert_eq!(b.observe("epic-2", idle(1), CAP, t0 + 120 * MIN), None);
        // 本物の入力で戻る
        b.observe("epic-2", working(1), CAP, t0 + 121 * MIN);
        b.observe("epic-2", idle(2), CAP, t0 + 122 * MIN);
        assert_eq!(
            b.observe("epic-2", idle(2), CAP, t0 + 172 * MIN),
            Some(Event::Send { nth: 1 })
        );
    }

    #[test]
    fn a_keepalive_that_does_not_move_the_agent_stops_until_a_real_input() {
        let mut b = Book::default();
        let t0 = Instant::now();
        b.observe("main", idle(1), CAP, t0);
        assert_eq!(
            b.observe("main", idle(1), CAP, t0 + 50 * MIN),
            Some(Event::Send { nth: 1 })
        );
        b.sent("main", t0 + 50 * MIN);
        assert_eq!(b.observe("main", idle(1), CAP, t0 + 59 * MIN), None);
        assert_eq!(
            b.observe("main", idle(1), CAP, t0 + 60 * MIN),
            Some(Event::Failed)
        );
        assert_eq!(b.observe("main", idle(1), CAP, t0 + 100 * MIN), None);
        // 本物の入力（作業中を見た）で戻る
        b.observe("main", working(1), CAP, t0 + 200 * MIN);
        b.observe("main", idle(2), CAP, t0 + 201 * MIN);
        assert_eq!(
            b.observe("main", idle(2), CAP, t0 + 251 * MIN),
            Some(Event::Send { nth: 1 })
        );
    }

    #[test]
    fn an_unsent_keepalive_is_retried_on_the_next_look() {
        let mut b = Book::default();
        let t0 = Instant::now();
        b.observe("main", idle(1), CAP, t0);
        assert_eq!(
            b.observe("main", idle(1), CAP, t0 + 50 * MIN),
            Some(Event::Send { nth: 1 })
        );
        // 人間が書きかけで送れなかった（sent を呼ばない）
        assert_eq!(
            b.observe("main", idle(1), CAP, t0 + 52 * MIN),
            Some(Event::Send { nth: 1 })
        );
    }

    /// 設定の既定は入・12 時間で、既定のままなら config.json に書かない（前からの設定ファイルも既定で読める）
    #[test]
    fn account_settings_default_to_on_for_twelve_hours() {
        let a = crate::config::Account::new("x", 0);
        assert!(a.cache_keepalive);
        assert_eq!(a.cache_keepalive_hours, 12);
        let v = serde_json::to_value(&a).unwrap();
        assert!(v.get("cache_keepalive").is_none());
        let old: crate::config::Account = serde_json::from_str(r#"{"id":"x"}"#).unwrap();
        assert!(old.cache_keepalive);
        assert_eq!(old.cache_keepalive_hours, 12);
        let mut off = a;
        off.cache_keepalive = false;
        let back: crate::config::Account =
            serde_json::from_value(serde_json::to_value(&off).unwrap()).unwrap();
        assert!(!back.cache_keepalive);
    }

    #[test]
    fn off_or_zero_hours_never_sends() {
        let mut b = Book::default();
        let t0 = Instant::now();
        let off = cap_of(false, 12);
        b.observe("main", idle(1), off, t0);
        assert_eq!(b.observe("main", idle(1), off, t0 + 51 * MIN), None);
        assert_eq!(cap_of(true, 0), Duration::ZERO);
        assert_eq!(cap_of(true, 12), CAP);
    }
}

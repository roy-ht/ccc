//! 403（`Please run /login · API Error: 403 Forbidden`）で止まったエージェントを、時間をおいて促し直す。
//!
//! この 403 は、ほとんどがネットワークの一時的な切断で出る（本当にログインが切れたときはまれ）。
//! そこで、すぐ認証切れ（ログイン・人間への知らせ）にせず、待ち時間を延ばしながら続きを促す。
//! 決まった回数促しても同じ 403 で止まるときだけ、今までどおり認証切れの扱いにする。
//!
//! ネットワークにつながっている目安: 止まった後に、ほかのエージェントがエラーなしで応答を終えた。
//! 目安があれば最初の待ち時間で促し、無ければ決まった待ち時間まで待つ。

use std::collections::HashMap;
use std::time::{Duration, Instant};

/// 一時的な切断とみなす認証エラーか（`API Error: 403` を含む行）。
pub fn is_transient(line: &str) -> bool {
    line.contains("403")
}

/// 促し直すときに送る言葉。
pub const PROMPT: &str = "[ccc] API のエラー（403 · Please run /login）で止まっていました。多くはネットワークの一時的な切断で出るため、続きを促します。中断したところから作業を続けてください。";

/// 待ち時間と回数。
#[derive(Debug, Clone, PartialEq)]
pub struct Policy {
    /// n 回目の促しまでの待ち時間（秒）。回数が多ければ最後の値を使う
    pub delays_secs: Vec<u64>,
    /// 促す回数の上限。これだけ促しても 403 で止まるなら、認証切れの扱いにする（0 なら促さない）
    pub max: u32,
}

impl Policy {
    /// `count` 回促した後の、次の待ち時間。
    pub fn delay(&self, count: u32) -> Duration {
        let secs = self
            .delays_secs
            .get(count as usize)
            .or(self.delays_secs.last())
            .copied()
            .unwrap_or(60);
        Duration::from_secs(secs)
    }
}

#[derive(Debug, Clone)]
struct Entry {
    /// これまでに促した回数
    count: u32,
    /// 最後に 403 を見つけた時刻
    since: Instant,
    /// 促すのを待っている（促した後は、次の 403 か回復を待つ）
    waiting: bool,
}

/// 403 を見つけたときの判断。
#[derive(Debug, Clone, PartialEq)]
pub enum Found {
    /// 待ってから促す（`next` 回目。待ち時間）
    Wait { next: u32, delay: Duration },
    /// 既に促す予定に入っている
    AlreadyWaiting,
    /// 決まった回数促しても直らない。認証切れの扱いにする（促した回数）
    GiveUp { tried: u32 },
}

/// 促す時刻が来たエージェント。
#[derive(Debug, Clone, PartialEq)]
pub struct Due {
    pub name: String,
    /// 何回目の促しか（1 から）
    pub nth: u32,
    /// 止まってからの時間
    pub waited: Duration,
}

/// エージェントごとの促し直しの台帳。
#[derive(Debug, Default)]
pub struct Book {
    entries: HashMap<String, Entry>,
    /// 最後に、どれかのエージェントがエラーなしで応答を終えた時刻
    api_ok_at: Option<Instant>,
}

impl Book {
    /// 画面に 403 を見つけた。
    pub fn found(&mut self, name: &str, now: Instant, policy: &Policy) -> Found {
        let e = self.entries.entry(name.to_string()).or_insert(Entry {
            count: 0,
            since: now,
            waiting: false,
        });
        if e.waiting {
            return Found::AlreadyWaiting;
        }
        if e.count >= policy.max {
            let tried = e.count;
            self.entries.remove(name);
            return Found::GiveUp { tried };
        }
        e.since = now;
        e.waiting = true;
        Found::Wait {
            next: e.count + 1,
            delay: policy.delay(e.count),
        }
    }

    /// エージェントがエラーなしで応答を終えた（ネットワークにつながっている目安。台帳から外す）。
    /// 台帳に入っていたら true。
    pub fn cleared(&mut self, name: &str, now: Instant) -> bool {
        self.api_ok_at = Some(now);
        self.entries.remove(name).is_some()
    }

    /// エージェントが居なくなった。
    pub fn forget(&mut self, name: &str) {
        self.entries.remove(name);
    }

    #[cfg(test)]
    pub fn is_waiting(&self, name: &str) -> bool {
        self.entries.get(name).is_some_and(|e| e.waiting)
    }

    /// 促す時刻が来たものを返し、促したことにする。
    /// 止まった後にほかのエージェントが応答を得ていれば、最初の待ち時間で促す。
    pub fn take_due(&mut self, now: Instant, policy: &Policy) -> Vec<Due> {
        let online_since = self.api_ok_at;
        let mut out = vec![];
        for (name, e) in self.entries.iter_mut().filter(|(_, e)| e.waiting) {
            let mut delay = policy.delay(e.count);
            if online_since.is_some_and(|t| t > e.since) {
                delay = delay.min(policy.delay(0));
            }
            let waited = now.saturating_duration_since(e.since);
            if waited >= delay {
                e.count += 1;
                e.waiting = false;
                out.push(Due {
                    name: name.clone(),
                    nth: e.count,
                    waited,
                });
            }
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }
}

/// 時間を人の読む形にする（1 分より短ければ秒、それ以上は分に丸める）。
pub fn human(d: Duration) -> String {
    let s = d.as_secs();
    if s < 60 {
        format!("{s} 秒")
    } else {
        format!("{} 分", (s + 30) / 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> Policy {
        Policy {
            delays_secs: vec![60, 180, 600],
            max: 3,
        }
    }

    fn at(t0: Instant, secs: u64) -> Instant {
        t0 + Duration::from_secs(secs)
    }

    #[test]
    fn only_403_is_transient() {
        assert!(is_transient("Please run /login · API Error: 403 Forbidden"));
        assert!(!is_transient("Login expired · Please run /login"));
    }

    #[test]
    fn delays_grow_and_stay_at_the_last() {
        let p = policy();
        assert_eq!(p.delay(0), Duration::from_secs(60));
        assert_eq!(p.delay(2), Duration::from_secs(600));
        assert_eq!(p.delay(7), Duration::from_secs(600));
    }

    /// 1 分・3 分・10 分と待って促し、3 回促しても 403 なら諦める
    #[test]
    fn prompts_with_backoff_then_gives_up() {
        let p = policy();
        let mut b = Book::default();
        let t0 = Instant::now();
        let mut t = 0;
        for (nth, wait) in [(1, 60), (2, 180), (3, 600)] {
            assert_eq!(
                b.found("epic-1", at(t0, t), &p),
                Found::Wait {
                    next: nth,
                    delay: Duration::from_secs(wait)
                }
            );
            // 同じ 403 を何度見つけても、予定は 1 つ
            assert_eq!(b.found("epic-1", at(t0, t + 1), &p), Found::AlreadyWaiting);
            assert!(b.take_due(at(t0, t + wait - 1), &p).is_empty());
            let due = b.take_due(at(t0, t + wait), &p);
            assert_eq!(due.len(), 1);
            assert_eq!(due[0].nth, nth);
            assert!(!b.is_waiting("epic-1"));
            t += wait + 5;
        }
        assert_eq!(b.found("epic-1", at(t0, t), &p), Found::GiveUp { tried: 3 });
        // 諦めた後に見つけたら、数え直す
        assert!(matches!(
            b.found("epic-1", at(t0, t + 1), &p),
            Found::Wait { next: 1, .. }
        ));
    }

    /// 促した後にエラーなしで応答を終えたら、数え直す
    #[test]
    fn recovery_resets_the_count() {
        let p = policy();
        let mut b = Book::default();
        let t0 = Instant::now();
        b.found("epic-1", t0, &p);
        assert_eq!(b.take_due(at(t0, 60), &p).len(), 1);
        assert!(b.cleared("epic-1", at(t0, 90)));
        assert!(matches!(
            b.found("epic-1", at(t0, 100), &p),
            Found::Wait { next: 1, .. }
        ));
    }

    /// ほかのエージェントが応答を得ていれば、長い待ち時間でも最初の待ち時間で促す
    #[test]
    fn other_agents_success_shortens_the_wait() {
        let p = policy();
        let mut b = Book::default();
        let t0 = Instant::now();
        b.found("epic-1", t0, &p);
        b.take_due(at(t0, 60), &p);
        b.found("epic-1", at(t0, 100), &p); // 次は 3 分待つ
        assert!(b.take_due(at(t0, 160), &p).is_empty());
        assert!(!b.cleared("main", at(t0, 120)));
        let due = b.take_due(at(t0, 160), &p);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].nth, 2);
    }

    #[test]
    fn zero_max_gives_up_at_once() {
        let p = Policy {
            delays_secs: vec![60],
            max: 0,
        };
        let mut b = Book::default();
        assert_eq!(b.found("x", Instant::now(), &p), Found::GiveUp { tried: 0 });
    }

    #[test]
    fn human_readable_delay() {
        assert_eq!(human(Duration::from_secs(180)), "3 分");
        assert_eq!(human(Duration::from_secs(200)), "3 分");
        assert_eq!(human(Duration::from_secs(45)), "45 秒");
    }
}

//! 止まっている Main session・Epic Agent に短い入力を送り、プロンプトのキャッシュを切らさない
//! （判断は crate::cache_keepalive。docs/ccc2-cache-keepalive.md）。

use super::*;
use crate::cache_keepalive::{self as ka, Event, Seen};

impl Orchestrator {
    /// 2 秒ごとに、エージェントの様子を台帳に渡し、時刻が来たものに `[ccc] keepalive` を送る。
    /// 送信待ちの表は通さない（2 分の遅れの知らせ・Main の札の付け直しを起こさないため）。
    pub(super) fn keepalive(&mut self, c: &Client) {
        if !due(&mut self.last_keepalive, Duration::from_secs(2)) {
            return;
        }
        let cap = ka::cap_of(
            self.account.cache_keepalive,
            self.account.cache_keepalive_hours,
        );
        let Ok(held) = self.board.held_agents() else {
            return;
        };
        let queued: HashSet<String> = match self.board.pending_outbox() {
            Ok(items) => items.into_iter().map(|i| i.target).collect(),
            Err(_) => return,
        };
        let agents: Vec<(String, AgentView)> = self
            .shared()
            .agents
            .iter()
            .filter(|(n, a)| {
                a.live && (n.as_str() == launch::MAIN || launch::epic_id_of_agent(n).is_some())
            })
            .map(|(n, a)| (n.clone(), a.clone()))
            .collect();
        let alive: HashSet<&str> = agents.iter().map(|(n, _)| n.as_str()).collect();
        for gone in self.keepalive.names() {
            if !alive.contains(gone.as_str()) {
                self.keepalive.forget(&gone);
            }
        }
        let now = Instant::now();
        for (name, a) in &agents {
            let epic_id = launch::epic_id_of_agent(name);
            let eligible = idle_for_keepalive(a)
                && !held.contains_key(name.as_str())
                && !queued.contains(name)
                && epic_id.is_none_or(|id| self.epic_takes_keepalive(id));
            let seen = Seen {
                working: a.status.as_ref().is_some_and(|s| s.state == "working"),
                turn: a.turn,
                eligible,
            };
            match self.keepalive.observe(name, seen, cap, now) {
                None => {}
                Some(Event::Send { nth }) => {
                    match c.send_unless_typing(name, ka::PROMPT) {
                        Ok(_) => {
                            self.keepalive.sent(name, now);
                            self.check(self.board.add_keepalive(name, epic_id, "sent"));
                            if nth == 1 {
                                self.log(format!("{name}: 止まって 50 分たったので、キャッシュを保つ入力を送りました"));
                            }
                        }
                        // 人間が書きかけ・確認の画面: 次の巡回で送り直す（58 分を過ぎたら諦める）
                        Err(e) if matches!(e.kind.as_str(), "blocked" | "person_typing") => {}
                        Err(e) => {
                            if e.kind == "io" {
                                self.drop_client(&e.to_string());
                                return;
                            }
                            self.log(format!("{name}: キャッシュを保つ入力を送れません: {e}"));
                        }
                    }
                }
                Some(Event::Failed) => {
                    self.check(self.board.add_keepalive(name, epic_id, "failed"));
                    self.log(format!(
                        "{name}: キャッシュを保つ入力を送りましたが動きませんでした。次の入力まで送りません"
                    ));
                }
                Some(Event::Expired) => {
                    self.check(self.board.add_keepalive(name, epic_id, "expired"));
                }
            }
        }
    }

    /// Epic Agent に送ってよい Epic か（実行中・要判断・確認待ちで、Project で切っていない）。
    fn epic_takes_keepalive(&self, id: i64) -> bool {
        let Ok(e) = self.board.get_epic(id) else {
            return false;
        };
        epic_state_takes_keepalive(e.state)
            && e.project_id
                .is_none_or(|p| self.board.get_project(p).is_ok_and(|p| !p.keepalive_off))
    }
}

/// 送ってよい Epic の状態（docs/ccc2-cache-keepalive.md 1.3）。
pub(super) fn epic_state_takes_keepalive(s: EpicState) -> bool {
    matches!(
        s,
        EpicState::Running | EpicState::NeedsDecision | EpicState::Reported
    )
}

/// 入力待ちで止まっているか（作業中・裏の作業を待っている・確認の画面・認証切れ・状態の報告が無いときは送らない）。
pub(super) fn idle_for_keepalive(a: &AgentView) -> bool {
    a.live
        && a.background.is_empty()
        && a.status
            .as_ref()
            .is_some_and(|s| matches!(s.state.as_str(), "idle" | "done"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ccc2_board::{BgKind, BgTask};

    fn agent(state: &str, kind: Option<&str>, bg: bool) -> AgentView {
        AgentView {
            live: true,
            status: Some(ccc2_rt::Status {
                state: state.into(),
                kind: kind.map(str::to_string),
                ..Default::default()
            }),
            background: if bg {
                vec![BgTask {
                    kind: BgKind::Shell,
                    task_id: "b1".into(),
                    label: "cargo test".into(),
                    started_at: 0,
                    wake_at: None,
                    recurring: false,
                    last_event_at: None,
                    note: None,
                }]
            } else {
                vec![]
            },
            ..Default::default()
        }
    }

    /// 入力待ちだけに送る。作業中・裏の作業待ち・確認の画面・認証切れ（kind=auth）・端末が終わったものには送らない
    #[test]
    fn only_idle_agents_without_dialogs_or_background_work_take_a_keepalive() {
        assert!(idle_for_keepalive(&agent("idle", None, false)));
        assert!(idle_for_keepalive(&agent("done", None, false)));
        assert!(!idle_for_keepalive(&agent("working", None, false)));
        assert!(!idle_for_keepalive(&agent("idle", None, true)));
        assert!(!idle_for_keepalive(&agent(
            "blocked",
            Some("permission"),
            false
        )));
        assert!(!idle_for_keepalive(&agent("blocked", Some("auth"), false)));
        let mut gone = agent("idle", None, false);
        gone.live = false;
        assert!(!idle_for_keepalive(&gone));
        assert!(!idle_for_keepalive(&AgentView {
            live: true,
            ..Default::default()
        }));
    }

    /// 実行中・要判断・確認待ちの Epic には送り、閉じた・失敗・中止・待機の Epic には送らない
    #[test]
    fn keepalives_go_to_running_waiting_and_reported_epics_only() {
        for s in [
            EpicState::Running,
            EpicState::NeedsDecision,
            EpicState::Reported,
        ] {
            assert!(epic_state_takes_keepalive(s), "{s:?}");
        }
        for s in [
            EpicState::Pending,
            EpicState::Done,
            EpicState::Failed,
            EpicState::Cancelled,
        ] {
            assert!(!epic_state_takes_keepalive(s), "{s:?}");
        }
    }
}

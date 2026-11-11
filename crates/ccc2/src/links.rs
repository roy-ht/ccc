//! アカウントをまたぐ連携（引き継ぎ・請け負い）の、このアカウントの側の処理。
//!
//! 台帳（`~/.ccc2/exchange.db`）を見て、自分の Task Board に知らせを書き、状態を台帳に映す。
//! 情報の流れの決まりは ccc2_board::exchange と specs/ccc2/accounts.md 7 章。

use ccc2_board::{Board, Exchange, LinkOrigin, MessageKind, NewMessage};
use std::collections::HashMap;

/// アカウントの ID → (表示名, 起動時に固定したレベル)。
pub type AccountNames = HashMap<String, (String, Option<crate::config::Level>)>;

pub fn account_names() -> AccountNames {
    crate::config::Config::load()
        .map(|c| {
            c.accounts
                .into_iter()
                .map(|a| {
                    let level = crate::levels::level_of(&a.id);
                    (a.id.clone(), (a.label().to_string(), level))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 知らせの中で使う表示「「名前」（レベル X）」。知らないアカウントは ID のまま。
pub fn quoted_label(names: &AccountNames, id: &str) -> String {
    match names.get(id) {
        Some((name, level)) => format!(
            "「{name}」（レベル {}）",
            level.map(|l| l.label()).unwrap_or("?")
        ),
        None => id.to_string(),
    }
}

/// 台帳と自分の Task Board を突き合わせる。うまくいかなかったことを返す（呼ぶ側が記録に残す）。
/// - 自分あての新しい依頼 → Main session に知らせる（依頼の本文は元のレベル以下なので書いてよい）
/// - 自分が受けた・請け負った連携 → 自分の Epic の状態を台帳に映す（状態だけ）
/// - 自分が元の連携の状態が変わった → 自分の Task Board に記録し、区切りでは Main session に知らせる（状態だけ）
///
/// 知らせを書けなかったものは「知らせた」にしない（次の回にやり直す）。
pub fn sync(board: &Board, x: &Exchange, me: &str, name: &dyn Fn(&str) -> String) -> Vec<String> {
    let mut errors = vec![];
    match x.unnotified_requests(me) {
        Ok(reqs) => {
            for l in reqs {
                let src = l
                    .source_epic_id
                    .map(|t| format!(" の #{t}"))
                    .unwrap_or_default();
                let posted = board.add_message(&NewMessage {
                    epic_id: None,
                    kind: MessageKind::System,
                    author: "ccc".into(),
                    body: format!(
                        "アカウント {}{src} から引き継ぎの依頼 link #{}「{}」: {} → 自分の Project を決めて link_accept({}, project) で受けるか、link_decline({}) で断ってください",
                        name(&l.source_account),
                        l.id,
                        l.title,
                        l.body,
                        l.id,
                        l.id
                    ),
                    reference: Some(format!("link:{}", l.id)),
                    notify_main: true,
                });
                match posted.map_err(|e| e.to_string()) {
                    Ok(_) => {
                        if let Err(e) = x.mark_worker_notified(l.id) {
                            errors.push(format!("link #{} を知らせ済みにできません: {e}", l.id));
                        }
                    }
                    Err(e) => errors.push(format!("link #{} の依頼を書けません: {e}", l.id)),
                }
            }
        }
        Err(e) => errors.push(e.to_string()),
    }
    match x.for_account(me) {
        Ok(links) => {
            for l in links
                .iter()
                .filter(|l| l.worker_account == me && !l.is_closed())
            {
                if let Some(t) = l.worker_epic_id.and_then(|t| board.get_epic(t).ok())
                    && let Err(e) = x.set_state(l.id, t.state.as_str())
                {
                    errors.push(format!("link #{} の状態を映せません: {e}", l.id));
                }
            }
        }
        Err(e) => errors.push(e.to_string()),
    }
    match x.unseen_by_source(me) {
        Ok(changed) => {
            for l in changed {
                // 頼んだ直後の「受付待ち」は、頼んだときの記録と重なるので残さない
                if l.state != "requested" {
                    let what = match l.origin {
                        LinkOrigin::Handoff => {
                            format!("{} への引き継ぎ「{}」", name(&l.worker_account), l.title)
                        }
                        LinkOrigin::Take => format!("{} による請け負い", name(&l.worker_account)),
                    };
                    // 区切り（受けた・断られた・終わった・要判断）だけ Main session に知らせる
                    let notify = matches!(
                        l.state.as_str(),
                        "declined" | "done" | "failed" | "cancelled" | "needs_decision"
                    ) || matches!(l.source_seen.as_deref(), None | Some("requested"));
                    let epic_id = l.source_epic_id.filter(|t| board.get_epic(*t).is_ok());
                    let posted = board.add_message(&NewMessage {
                        epic_id,
                        kind: MessageKind::System,
                        author: "ccc".into(),
                        body: format!(
                            "link #{}: {what}が「{}」になりました（相手の作業の内容は見えません）",
                            l.id,
                            l.state_label()
                        ),
                        reference: Some(format!("link:{}", l.id)),
                        notify_main: notify,
                    });
                    if let Err(e) = posted {
                        errors.push(format!("link #{} の状態を書けません: {e}", l.id));
                        continue;
                    }
                }
                if let Err(e) = x.mark_source_seen(l.id, &l.state) {
                    errors.push(format!("link #{} を確認済みにできません: {e}", l.id));
                }
            }
        }
        Err(e) => errors.push(e.to_string()),
    }
    errors
}

#[cfg(test)]
mod tests {
    use super::*;
    use ccc2_board::{EpicState, Level, NewEpic, NewProject};

    fn board_with_epic() -> (Board, i64) {
        let b = Board::open_in_memory().unwrap();
        let p = b
            .create_project(&NewProject {
                name: "p".into(),
                host: None,
                dir: "/tmp".into(),
                shared: vec![],
                copied: vec![],
                cleanup: vec![],
            })
            .unwrap();
        let t = b
            .create_epic(&NewEpic {
                cwd: "/tmp".into(),
                project_id: Some(p.id),
                ..NewEpic::new("t", "g")
            })
            .unwrap();
        (b, t.id)
    }

    fn name(id: &str) -> String {
        format!("<{id}>")
    }

    /// ccc（ccc2 自身）が書いた、連携についての記録。
    fn link_msgs(b: &Board) -> Vec<(bool, String)> {
        b.recent_messages(100)
            .unwrap()
            .into_iter()
            .filter(|m| {
                m.reference
                    .as_deref()
                    .is_some_and(|r| r.starts_with("link:"))
            })
            .map(|m| (m.notify_main != 0, m.body))
            .rev()
            .collect()
    }

    #[test]
    fn handoff_round_trip_carries_only_state_back() {
        let x = Exchange::open_in_memory().unwrap();
        let (lower, ltask) = board_with_epic();
        let (upper, utask) = board_with_epic();
        let l = x
            .request_handoff("lo", Level::B, Some(ltask), "up", Level::A, "依頼", "本文")
            .unwrap();

        // 受ける側: 依頼が 1 回だけ Main session に知らされる
        assert!(sync(&upper, &x, "up", &name).is_empty());
        assert!(sync(&upper, &x, "up", &name).is_empty());
        let got = link_msgs(&upper);
        assert_eq!(got.len(), 1);
        assert!(got[0].0 && got[0].1.contains("本文") && got[0].1.contains("<lo>"));

        // 頼んだ側: 受付待ちは記録しない
        sync(&lower, &x, "lo", &name);
        assert!(link_msgs(&lower).is_empty());

        // 受けて、受ける側の Epic の状態が台帳に映る
        x.accept(l.id, "up", utask, "pending").unwrap();
        upper.set_epic_state(utask, EpicState::Running).unwrap();
        upper.set_epic_result(utask, "上の成果", None).unwrap();
        sync(&upper, &x, "up", &name);
        assert_eq!(x.get(l.id).unwrap().state, "running");

        // 頼んだ側には状態だけが届く。受けられた最初の知らせは Main session にも知らせる
        sync(&lower, &x, "lo", &name);
        let got = link_msgs(&lower);
        assert_eq!(got.len(), 1);
        assert!(got[0].0 && got[0].1.contains("実行中") && !got[0].1.contains("上の成果"));

        // 完了は知らせる。同じ状態ではもう書かない
        upper.set_epic_state(utask, EpicState::Done).unwrap();
        sync(&upper, &x, "up", &name);
        sync(&lower, &x, "lo", &name);
        sync(&lower, &x, "lo", &name);
        let got = link_msgs(&lower);
        assert_eq!(got.len(), 2);
        assert!(got[1].0 && got[1].1.contains("完了"));
        // 頼んだ側の記録はその Epic に付く
        assert!(
            lower
                .messages_for_epic(ltask)
                .unwrap()
                .iter()
                .any(|m| m.body.contains("完了"))
        );
    }

    #[test]
    fn running_after_running_is_recorded_but_not_notified() {
        let x = Exchange::open_in_memory().unwrap();
        let (lower, ltask) = board_with_epic();
        let l = x
            .record_take("lo", Level::B, ltask, "up", Level::A, 9, "pending")
            .unwrap();
        sync(&lower, &x, "lo", &name);
        x.set_state(l.id, "running").unwrap();
        sync(&lower, &x, "lo", &name);
        let got = link_msgs(&lower);
        assert_eq!(got.len(), 2);
        // 請け負われた最初の知らせは Main session に。途中の「実行中」は記録だけ
        assert!(got[0].0 && got[0].1.contains("請け負い"));
        assert!(!got[1].0 && got[1].1.contains("実行中"));
    }
}

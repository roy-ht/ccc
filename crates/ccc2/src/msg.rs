//! ccc2 が Task Board に書く記録（書き手は ccc2 自身の `ccc` か、画面で操作した人間の `human`）。

use ccc2_board::{MessageKind, NewMessage};

/// ccc2 が書く記録。対象の要素は無し、Main session には知らせない。
/// 対象や知らせは [`CccMsg`] の `reference` / `notify` で付ける。
pub fn ccc_msg(epic_id: Option<i64>, kind: MessageKind, body: impl Into<String>) -> NewMessage {
    NewMessage {
        epic_id,
        kind,
        author: "ccc".into(),
        body: body.into(),
        reference: None,
        notify_main: false,
    }
}

/// 人間が画面で操作したことの記録（書き手は `human`）。対象の要素は無し、Main session には知らせない。
pub fn human_msg(epic_id: Option<i64>, kind: MessageKind, body: impl Into<String>) -> NewMessage {
    NewMessage {
        author: "human".into(),
        ..ccc_msg(epic_id, kind, body)
    }
}

/// [`ccc_msg`]・[`human_msg`] で作った記録に、対象の要素と知らせを付ける。
pub trait CccMsg {
    /// 対象の要素（`change:5` / `bundle:2` / `link:3` など）。
    fn reference(self, r: String) -> Self;
    /// Main session に知らせるか。
    fn notify(self, yes: bool) -> Self;
}

impl CccMsg for NewMessage {
    fn reference(mut self, r: String) -> Self {
        self.reference = Some(r);
        self
    }
    fn notify(mut self, yes: bool) -> Self {
        self.notify_main = yes;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ccc_msg_fills_the_fields() {
        let m = ccc_msg(Some(3), MessageKind::System, "本文")
            .reference("change:5".into())
            .notify(true);
        assert_eq!(m.epic_id, Some(3));
        assert_eq!(m.kind, MessageKind::System);
        assert_eq!(m.author, "ccc");
        assert_eq!(m.body, "本文");
        assert_eq!(m.reference.as_deref(), Some("change:5"));
        assert!(m.notify_main);
        let m = human_msg(None, MessageKind::Judgment, "y").notify(true);
        assert_eq!((m.author.as_str(), m.body.as_str()), ("human", "y"));
        assert!(m.notify_main && m.reference.is_none());
        let m = ccc_msg(None, MessageKind::Failure, String::from("x"));
        assert_eq!((m.reference, m.notify_main), (None, false));
    }
}

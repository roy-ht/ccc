//! Explorer で選んだ範囲・パスを、Epic Agent（または Main session）への入力欄に引用する。
//!
//! 送らずに入力欄に入れるだけにし、人間が依頼の文を書き足して送る。

use super::*;
use crate::ui::explorer::{Dest, Owner};
use std::path::Path;

impl BoardApp {
    /// Explorer の持ち主。根が Epic の worktree なら、その Epic（引用の送り先の既定）。
    pub(super) fn explorer_owner(&self, root: &str) -> Owner {
        let root = Path::new(root);
        let epic = self
            .epics
            .iter()
            .filter(|e| e.workdir.as_deref().is_some_and(|w| root.starts_with(w)))
            .max_by_key(|e| e.id)
            .map(|e| e.id);
        Owner {
            account: self.account.id.clone(),
            epic,
        }
    }

    /// 引用を入力欄の末尾に足し、その入力欄を出してフォーカスする（送りはしない）。
    pub fn receive_quote(
        &mut self,
        dest: Dest,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = match dest {
            Dest::Epic(id) => {
                if self.epic(id).is_none() {
                    self.flash(format!("Epic #{id} が見つかりません"));
                    cx.notify();
                    return;
                }
                self.talk_to_agent(id, None, window, cx);
                self.agent_input.clone()
            }
            Dest::Main => {
                self.menu = None;
                self.side = Side::Main;
                let fh = self.main_input.read(cx).focus_handle(cx);
                window.focus(&fh, cx);
                self.main_input.clone()
            }
        };
        self.layout.set_left_collapsed(false);
        input.update(cx, |i, cx| {
            let joined = append_quote(&i.text(), text);
            i.set_text(&joined, cx)
        });
        self.flash("引用を入力欄に入れました。依頼の文を書き足して送ってください");
        cx.notify();
    }
}

/// 書きかけの文の後ろに引用を足す（書きかけがあれば空行を挟む）。
fn append_quote(current: &str, quote: &str) -> String {
    if current.trim().is_empty() {
        quote.to_string()
    } else {
        format!("{}\n\n{quote}", current.trim_end())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quote_is_appended_after_draft() {
        assert_eq!(append_quote("", "引用"), "引用");
        assert_eq!(append_quote(" \n", "引用"), "引用");
        assert_eq!(append_quote("直して\n", "引用"), "直して\n\n引用");
    }
}

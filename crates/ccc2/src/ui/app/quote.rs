//! Explorer で選んだ範囲・パスを、Epic Agent（または Main session）への入力欄に引用する。
//!
//! 送らずに入力欄に入れるだけにし、人間が依頼の文を書き足して送る。
//!
//! 会話の欄でエージェントの応答の一部を選び、右クリックの「返答する」で入力欄に引用するときの
//! 形（各行の頭に `> `）もここで作る（docs/ccc2-reply-quote.md）。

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

impl BoardApp {
    /// ホワイトボードの「選んで頼む」（ui/whiteboard）。`epic` があればその Epic Agent へ、
    /// 無ければ Main session へ、ボードのある Project の札を付けて送る（入力欄は通さない）。
    pub fn send_board_ask(
        &mut self,
        epic: Option<i64>,
        board: &Path,
        text: String,
        cx: &mut Context<Self>,
    ) -> Result<String, String> {
        let r = match epic {
            Some(id) => self.instruct_epic(id, text),
            None => {
                self.release_on_send(launch::MAIN);
                let text = match self.project_of_path(board) {
                    Some(p) => ccc2_board::topic::with_tag(&p, &text),
                    None => text,
                };
                self.board
                    .enqueue_human(launch::MAIN, &text)
                    .map(|_| "Main session に送りました".to_string())
                    .map_err(|e| e.to_string())
            }
        };
        match &r {
            Ok(m) | Err(m) => self.flash(m.clone()),
        }
        self.reload();
        cx.notify();
        r
    }

    /// ファイルのある Project の名前（Project のディレクトリか、その Project の Epic の worktree の中なら）。
    fn project_of_path(&self, p: &Path) -> Option<String> {
        let under = |d: &str| !d.is_empty() && p.starts_with(d);
        let by_dir = self
            .projects
            .iter()
            .filter(|x| x.host.is_none() && under(&x.dir))
            .max_by_key(|x| x.dir.len());
        let by_epic = || {
            self.epics
                .iter()
                .find(|e| e.workdir.as_deref().is_some_and(under))
                .and_then(|e| e.project_id)
                .and_then(|id| self.projects.iter().find(|x| x.id == id))
        };
        by_epic().or(by_dir).map(|x| x.name.clone())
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

/// 「返答する」で引用する行数・文字数の上限。超えた分は省き、省いたことを引用の最後の行に書く。
const REPLY_QUOTE_LINES: usize = 40;
const REPLY_QUOTE_CHARS: usize = 4000;

/// 選んだ文を引用の形（各行の頭に `> `。空の行は `>`）にする。前後の空の行は除く。
/// 長すぎるときは前から上限までにし、省いたことを書き添える。引用する文が無ければ None。
pub(super) fn reply_quote(selected: &str) -> Option<String> {
    let lines: Vec<&str> = selected.lines().map(str::trim_end).collect();
    let first = lines.iter().position(|l| !l.trim().is_empty())?;
    let last = lines.iter().rposition(|l| !l.trim().is_empty())?;
    let lines = &lines[first..=last];
    let mut out: Vec<String> = vec![];
    let mut chars = 0;
    let mut cut = false;
    for l in lines {
        if out.len() >= REPLY_QUOTE_LINES || chars >= REPLY_QUOTE_CHARS {
            cut = true;
            break;
        }
        let n = l.chars().count();
        let l: String = if chars + n > REPLY_QUOTE_CHARS {
            cut = true;
            l.chars().take(REPLY_QUOTE_CHARS - chars).collect()
        } else {
            l.to_string()
        };
        chars += n;
        out.push(if l.is_empty() {
            ">".into()
        } else {
            format!("> {l}")
        });
        if cut {
            break;
        }
    }
    if cut {
        out.push(format!(
            "> …（長いので後ろを省きました。選んだのは全 {} 行）",
            lines.len()
        ));
    }
    Some(out.join("\n"))
}

/// 書きかけの文の後ろに「返答する」の引用を足す。引用の後ろに空の行を置き、続けて返事を書けるようにする
/// （カーソルは末尾＝空の行の次の行に来る）。書きかけがあれば消さずに、空の行を挟んで後ろに足す。
pub(super) fn append_reply_quote(current: &str, quote: &str) -> String {
    format!("{}\n\n", append_quote(current, quote))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reply_quote_marks_each_line() {
        assert_eq!(reply_quote("一行目").as_deref(), Some("> 一行目"));
        // 複数の行・途中の空の行・行末の空白・前後の空の行
        assert_eq!(
            reply_quote("\n\n手順 1  \n\n手順 2\r\n\n").as_deref(),
            Some("> 手順 1\n>\n> 手順 2")
        );
        assert_eq!(reply_quote(""), None);
        assert_eq!(reply_quote(" \n\t\n"), None);
    }

    #[test]
    fn reply_quote_cuts_long_selection() {
        let many: Vec<String> = (1..=100).map(|i| format!("行{i}")).collect();
        let q = reply_quote(&many.join("\n")).unwrap();
        let lines: Vec<&str> = q.lines().collect();
        assert_eq!(lines.len(), REPLY_QUOTE_LINES + 1);
        assert_eq!(lines[0], "> 行1");
        assert_eq!(lines[REPLY_QUOTE_LINES - 1], "> 行40");
        assert_eq!(
            lines[REPLY_QUOTE_LINES],
            "> …（長いので後ろを省きました。選んだのは全 100 行）"
        );
        // 1 行が長すぎるときは文字数で切る（文字の途中では切らない）
        let long = "あ".repeat(REPLY_QUOTE_CHARS + 10);
        let q = reply_quote(&long).unwrap();
        let lines: Vec<&str> = q.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].chars().count(), 2 + REPLY_QUOTE_CHARS);
        assert!(lines[1].contains("全 1 行"));
        // ちょうど上限なら省かない
        let exact: Vec<String> = (1..=REPLY_QUOTE_LINES).map(|i| format!("行{i}")).collect();
        assert!(
            !reply_quote(&exact.join("\n"))
                .unwrap()
                .contains("省きました")
        );
    }

    #[test]
    fn reply_quote_keeps_draft_and_leaves_blank_line() {
        // 入力欄が空: 引用、空の行、その次の行にカーソル
        assert_eq!(append_reply_quote("", "> 引用"), "> 引用\n\n");
        // 書きかけは消さず、空の行を挟んで後ろに足す
        assert_eq!(
            append_reply_quote("先に書いた文\n", "> 引用"),
            "先に書いた文\n\n> 引用\n\n"
        );
        // 2 回続けて引用しても、引用の間は空の行 1 つ
        let once = append_reply_quote("", "> 一つ目");
        assert_eq!(
            append_reply_quote(&once, "> 二つ目"),
            "> 一つ目\n\n> 二つ目\n\n"
        );
    }

    #[test]
    fn quote_is_appended_after_draft() {
        assert_eq!(append_quote("", "引用"), "引用");
        assert_eq!(append_quote(" \n", "引用"), "引用");
        assert_eq!(append_quote("直して\n", "引用"), "直して\n\n引用");
    }
}

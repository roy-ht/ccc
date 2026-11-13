//! 「直近の会話の記憶を消す」の確認の窓（specs/ccc2/memory.md 4.3）。
//!
//! ```text
//! ┌ 直近の会話の記憶を消す ────────────────────────────────┐
//! │ 本当に消しますか？ 消した記憶は元に戻せません。                │
//! │ 消すもの: Main session に渡す「直近の会話」（今の会話の分も）   │
//! │ 残るもの: 決まりごと（rules）・短期の記憶（memo）・会話の表示  │
//! │ 消すと Main session をすぐに起動し直します（今の会話は止まる）  │
//! │                                   [やめる（Enter）] [消す]   │
//! └────────────────────────────────────────────┘
//! ```
//! 「消す」を押すと、オーケストレーターが Main session を止め、消した時刻を残して、すぐに起動し直す。
//! 間違って押しても消えないように、既定（Enter）は「やめる」。Esc・窓の外を押しても消さずに閉じる。
//! 「消す」はマウスで押したときだけ（キーでは押せない）。

use super::*;
use gpui::KeyDownEvent;

/// 窓の表題。
pub(super) const TITLE: &str = "直近の会話の記憶を消す";
/// 窓の本文（1 行ずつ出す）。
pub(super) const BODY: [&str; 4] = [
    "本当に消しますか？ 消した記憶は元に戻せません。",
    "消すと、Main session をすぐに起動し直します。今の会話は途中でも止まります（返事を書いている途中でも止めます）",
    "消すもの: Main session に渡す「直近の会話」（今までの会話の分。今の会話の分も含みます）。起動し直した Main session には、直近の会話を空で渡します",
    "残るもの: 決まりごと（rules）と短期の記憶（memo）は消えず、起動し直した Main session にも渡します。画面の「会話」の表示と会話の記録もそのまま残ります",
];
/// 窓の下の案内。
pub(super) const HINT: &str = "Enter・Esc・窓の外を押すと、消さずに閉じます";

/// 窓が開いているときに押したキーの扱い。
#[derive(Debug, PartialEq, Eq)]
pub(super) enum KeyOutcome {
    /// 消さずに閉じる
    Cancel,
    /// 何もしない
    Ignore,
}

/// 押したキーをどう扱うか。Enter（既定の「やめる」）と Esc は閉じる。どのキーでも消さない。
pub(super) fn key_outcome(key: &str) -> KeyOutcome {
    match key {
        "enter" | "escape" | "space" => KeyOutcome::Cancel,
        _ => KeyOutcome::Ignore,
    }
}

impl BoardApp {
    /// 確認の窓を開く。キーを窓で受けるよう、窓に入力の向き先を移す。
    pub(super) fn open_clear_recall(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.main_menu_open = false;
        self.clear_recall_open = true;
        window.focus(&self.clear_recall_focus, cx);
        cx.notify();
    }

    /// 消さずに閉じる。
    pub(super) fn cancel_clear_recall(&mut self, cx: &mut Context<Self>) {
        self.clear_recall_open = false;
        cx.notify();
    }

    /// 承諾したので消し、Main session をすぐに起動し直す。
    pub(super) fn confirm_clear_recall(&mut self, cx: &mut Context<Self>) {
        self.clear_recall_open = false;
        // 止める・消す・起動し直すはオーケストレーターが順に行う（止めてから消した時刻を残す）
        match self.tx.send(Cmd::ClearRecallAndRestartMain) {
            Ok(()) => self.flash(
                "直近の会話の記憶を消し、Main session を起動し直しています（決まりごと・短期の記憶は残っています）",
            ),
            Err(e) => self.flash(format!("直近の会話の記憶を消せません: {e}")),
        }
        cx.notify();
    }

    /// 確認の窓（開いていなければ None）。窓全体を覆い、窓の外を押すと消さずに閉じる。
    pub(super) fn clear_recall_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.clear_recall_open {
            return None;
        }
        let mut shade = theme::bg();
        shade.a = 0.6;
        let cancel = div()
            .id("clear-recall-cancel")
            .px_3()
            .py_1()
            .rounded_md()
            .border_2()
            .border_color(theme::accent())
            .bg(theme::accent())
            .text_color(theme::bg())
            .font_weight(FontWeight::SEMIBOLD)
            .cursor_pointer()
            .child("やめる（Enter）")
            .on_click(cx.listener(|this, _, _, cx| this.cancel_clear_recall(cx)));
        let erase = div()
            .id("clear-recall-confirm")
            .px_3()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(theme::danger())
            .bg(theme::danger())
            .text_color(gpui::white())
            .font_weight(FontWeight::SEMIBOLD)
            .cursor_pointer()
            .hover(|d| d.opacity(0.85))
            .child("消す")
            .on_click(cx.listener(|this, _, _, cx| this.confirm_clear_recall(cx)));
        let panel = div()
            .id("clear-recall-dialog")
            .w(px(520.))
            .p_4()
            .rounded_lg()
            .border_1()
            .border_color(theme::danger())
            .bg(theme::panel())
            .shadow_lg()
            .flex()
            .flex_col()
            .gap_2()
            // 窓の中を押しても閉じない（外の面へ伝えない）
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::danger())
                    .child(TITLE),
            )
            .children(BODY.iter().map(|l| div().child(*l)))
            .child(
                div()
                    .pt_2()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(theme::dim())
                            .child(HINT),
                    )
                    .child(cancel)
                    .child(erase),
            );
        Some(
            gpui::deferred(
                div()
                    .id("clear-recall-overlay")
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .occlude()
                    .bg(shade)
                    .flex()
                    .items_center()
                    .justify_center()
                    .track_focus(&self.clear_recall_focus)
                    .key_context("ClearRecallDialog")
                    .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                        cx.stop_propagation();
                        if key_outcome(e.keystroke.key.as_str()) == KeyOutcome::Cancel {
                            this.cancel_clear_recall(cx);
                        }
                    }))
                    // 窓の外（暗くした面）を押したら消さずに閉じる
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| this.cancel_clear_recall(cx)),
                    )
                    .child(panel),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Enter（既定の「やめる」）・Esc では消さずに閉じ、どのキーでも消さない
    #[test]
    fn keys_never_clear() {
        assert_eq!(key_outcome("enter"), KeyOutcome::Cancel);
        assert_eq!(key_outcome("escape"), KeyOutcome::Cancel);
        assert_eq!(key_outcome("space"), KeyOutcome::Cancel);
        for k in ["a", "y", "tab", "backspace", "delete", "1"] {
            assert_eq!(key_outcome(k), KeyOutcome::Ignore, "{k}");
        }
    }

    /// 窓の文は、本当に消すかを問い、元に戻せないことと消える範囲・残るものを書く
    #[test]
    fn dialog_text_tells_what_is_cleared_and_kept() {
        let all = format!("{TITLE}\n{}\n{HINT}", BODY.join("\n"));
        assert!(all.contains("本当に消しますか？"));
        assert!(all.contains("元に戻せません"));
        assert!(all.contains("直近の会話"));
        assert!(all.contains("決まりごと（rules）") && all.contains("短期の記憶（memo）"));
        assert!(all.contains("消えず"));
        assert!(all.contains("Enter・Esc・窓の外"));
        assert!(all.contains("起動し直します") && all.contains("途中でも止まります"));
    }
}

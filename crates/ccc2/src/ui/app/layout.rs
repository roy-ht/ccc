//! 左右のサイドバーの幅と、たたむ・開く。
//!
//! - 左のサイドバー（会話など）と右のサイドバー（Project の一覧・選んだ要素の詳細）は、
//!   どちらも端のアイコンの列と中身のパネルからなる。境目をドラッグしてパネルの幅を変えられる。
//! - どちらもたためる。たたむ／開くボタンはアイコンの列の上端に置き、同じ部品（`bar_toggle`）で描く。
//! - 左の幅とたたんだ状態、右の幅はアカウントごとに `ui.json` に保存し、次に開いたときも保つ。
//!   サマリーの「未完了だけ」の切り替えも同じ `ui.json` に保存する（画面の見せ方の設定なので、ここにまとめる）。
//!   右は起動したときは必ずたたんだ状態にする（狭い画面で中央の Task Board を広く使うため）。
//! - 右は Epic・Task などを選ぶと詳細を自動で開き、詳細を閉じると選ぶ前の状態（たたむ・Project の一覧）に戻す。
//! - 幅には最小値・最大値があり、さらに中央の Task Board が `CENTER_MIN` より細くならないように
//!   窓の幅に合わせて縮める（保存した幅は変えず、表示のときだけ縮める）。

use super::*;
use gpui::{CursorStyle, MouseMoveEvent, MouseUpEvent};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// 左右の端のアイコンの列の幅。
pub(super) const ACTIVITY_W: f32 = 52.;
pub(super) const LEFT_DEFAULT: f32 = 460.;
pub(super) const LEFT_MIN: f32 = 300.;
pub(super) const LEFT_MAX: f32 = 1000.;
pub(super) const RIGHT_DEFAULT: f32 = 440.;
pub(super) const RIGHT_MIN: f32 = 320.;
pub(super) const RIGHT_MAX: f32 = 1000.;
/// 中央の欄（Task Board など）に必ず残す幅。
pub(super) const CENTER_MIN: f32 = 520.;
/// 境目のつまみの幅。
const HANDLE_W: f32 = 5.;

/// 右のサイドバーに出すもの。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RightTab {
    Projects,
    Detail,
}

/// 右のサイドバーの状態（保存しない）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Right {
    collapsed: bool,
    tab: RightTab,
}

/// どちらの境目をドラッグしているか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Edge {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Drag {
    edge: Edge,
    start_x: f32,
    start_w: f32,
}

/// 保存する中身。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    left_width: f32,
    right_width: f32,
    left_collapsed: bool,
    /// サマリーで未完了の Epic だけを出すか（見出しの「未完了だけ」の切り替え）
    summary_unfinished_only: bool,
}

impl Default for Saved {
    fn default() -> Self {
        Saved {
            left_width: LEFT_DEFAULT,
            right_width: RIGHT_DEFAULT,
            left_collapsed: false,
            summary_unfinished_only: false,
        }
    }
}

pub(super) struct Layout {
    saved: Saved,
    right: Right,
    /// 選んだことで詳細を自動で開いたとき、その前の右の状態（詳細を閉じたら戻す）
    restore: Option<Right>,
    drag: Option<Drag>,
    path: PathBuf,
}

impl Layout {
    /// 保存した状態を読む（無い・壊れているときは既定の値）。
    pub(super) fn load(path: PathBuf) -> Layout {
        let mut saved: Saved = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        saved.left_width = clamp(saved.left_width, LEFT_MIN, LEFT_MAX, LEFT_DEFAULT);
        saved.right_width = clamp(saved.right_width, RIGHT_MIN, RIGHT_MAX, RIGHT_DEFAULT);
        Layout {
            saved,
            right: Right {
                collapsed: true,
                tab: RightTab::Projects,
            },
            restore: None,
            drag: None,
            path,
        }
    }

    fn save(&self) {
        if let Ok(s) = serde_json::to_string_pretty(&self.saved)
            && let Err(e) = crate::config::write_atomic(&self.path, &s)
        {
            eprintln!("ccc2: 画面の配置を保存できません: {e}");
        }
    }

    pub(super) fn left_collapsed(&self) -> bool {
        self.saved.left_collapsed
    }

    pub(super) fn set_left_collapsed(&mut self, collapsed: bool) {
        if self.saved.left_collapsed != collapsed {
            self.saved.left_collapsed = collapsed;
            self.save();
        }
    }

    /// サマリーで未完了の Epic だけを出すか。
    pub(super) fn summary_unfinished_only(&self) -> bool {
        self.saved.summary_unfinished_only
    }

    pub(super) fn set_summary_unfinished_only(&mut self, on: bool) {
        if self.saved.summary_unfinished_only != on {
            self.saved.summary_unfinished_only = on;
            self.save();
        }
    }

    pub(super) fn right_collapsed(&self) -> bool {
        self.right.collapsed
    }

    pub(super) fn right_tab(&self) -> RightTab {
        self.right.tab
    }

    /// 右をたたむ・開く（人が操作したとき。自動で開いた印は消す）。
    pub(super) fn set_right_collapsed(&mut self, collapsed: bool) {
        self.right.collapsed = collapsed;
        self.restore = None;
    }

    /// 右のアイコンを押したとき: そのタブを開く。
    pub(super) fn open_right(&mut self, tab: RightTab) {
        self.right = Right {
            collapsed: false,
            tab,
        };
        self.restore = None;
    }

    /// 右のアイコンを押したとき: そのタブを開いていればたたみ、そうでなければそのタブを開く（トグル）。
    pub(super) fn press_right(&mut self, tab: RightTab) {
        if !self.right.collapsed && self.right.tab == tab {
            self.set_right_collapsed(true);
        } else {
            self.open_right(tab);
        }
    }

    /// 要素を選んだとき: 詳細を出していなければ自動で開き、前の状態を覚える。
    pub(super) fn show_detail(&mut self) {
        let detail = Right {
            collapsed: false,
            tab: RightTab::Detail,
        };
        if self.right != detail {
            self.restore.get_or_insert(self.right);
            self.right = detail;
        }
    }

    /// 詳細を閉じたとき: 自動で開いていたなら、前の状態に戻す。
    pub(super) fn end_detail(&mut self) {
        if let Some(r) = self.restore.take() {
            self.right = r;
        }
    }

    pub(super) fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// 表示するパネルの幅（左, 右）。窓の幅 `window_w` に合わせ、中央に `CENTER_MIN` を残すよう縮める。
    /// たたんでいる側は 0。
    pub(super) fn widths(&self, window_w: f32) -> (f32, f32) {
        fit(
            window_w,
            (!self.saved.left_collapsed).then_some(self.saved.left_width),
            (!self.right.collapsed).then_some(self.saved.right_width),
        )
    }

    fn start(&mut self, edge: Edge, x: f32, window_w: f32) {
        let (l, r) = self.widths(window_w);
        let start_w = match edge {
            Edge::Left => l,
            Edge::Right => r,
        };
        self.drag = Some(Drag {
            edge,
            start_x: x,
            start_w,
        });
    }

    /// ドラッグ中のマウスの位置から幅を決める。変わったら true。
    fn update(&mut self, x: f32, window_w: f32) -> bool {
        let Some(d) = self.drag else { return false };
        let (l, r) = self.widths(window_w);
        let dx = x - d.start_x;
        let room = |other: f32| window_w - 2. * ACTIVITY_W - CENTER_MIN - other - 2. * HANDLE_W;
        let (slot, w) = match d.edge {
            Edge::Left => (
                &mut self.saved.left_width,
                (d.start_w + dx).min(room(r)).clamp(LEFT_MIN, LEFT_MAX),
            ),
            Edge::Right => (
                &mut self.saved.right_width,
                (d.start_w - dx).min(room(l)).clamp(RIGHT_MIN, RIGHT_MAX),
            ),
        };
        let w = w.round();
        if *slot == w {
            return false;
        }
        *slot = w;
        true
    }

    fn finish(&mut self) {
        if self.drag.take().is_some() {
            self.save();
        }
    }

    /// 画面確認用: 幅を直接決める。
    pub(super) fn set_width(&mut self, edge: Edge, w: f32) {
        match edge {
            Edge::Left => self.saved.left_width = clamp(w, LEFT_MIN, LEFT_MAX, LEFT_DEFAULT),
            Edge::Right => self.saved.right_width = clamp(w, RIGHT_MIN, RIGHT_MAX, RIGHT_DEFAULT),
        }
        self.save();
    }
}

fn clamp(w: f32, min: f32, max: f32, default: f32) -> f32 {
    if w.is_finite() {
        w.clamp(min, max)
    } else {
        default
    }
}

/// 中央に `CENTER_MIN` を残すように、まず右・次に左を最小値まで縮める。
fn fit(window_w: f32, left: Option<f32>, right: Option<f32>) -> (f32, f32) {
    let mut l = left.map_or(0., |w| w.clamp(LEFT_MIN, LEFT_MAX));
    let mut r = right.map_or(0., |w| w.clamp(RIGHT_MIN, RIGHT_MAX));
    let handles = HANDLE_W * (left.is_some() as u8 + right.is_some() as u8) as f32;
    let mut over = l + r + 2. * ACTIVITY_W + handles + CENTER_MIN - window_w;
    if over > 0. && right.is_some() {
        let cut = over.min(r - RIGHT_MIN);
        r -= cut;
        over -= cut;
    }
    if over > 0. && left.is_some() {
        l -= over.min(l - LEFT_MIN);
    }
    (l, r)
}

impl BoardApp {
    pub(super) fn toggle_left(&mut self, cx: &mut Context<Self>) {
        let c = !self.layout.left_collapsed();
        self.layout.set_left_collapsed(c);
        cx.notify();
    }

    /// 左のアイコンを押したとき: その中身を開いていればたたみ、そうでなければその中身で開く（トグル）。
    /// Epic Agent に直接話しているときに「Main」を押したら、たたまずに Main session へ戻す。
    pub(super) fn press_left(&mut self, side: Side, cx: &mut Context<Self>) {
        if !self.layout.left_collapsed() && self.side == side {
            self.layout.set_left_collapsed(true);
        } else {
            self.side = side;
            self.layout.set_left_collapsed(false);
        }
        cx.notify();
    }

    /// サマリーの見出しの「未完了だけ」を切り替える（ui.json に保存）。
    pub(super) fn set_summary_unfinished_only(&mut self, on: bool, cx: &mut Context<Self>) {
        self.layout.set_summary_unfinished_only(on);
        cx.notify();
    }

    pub(super) fn toggle_right(&mut self, cx: &mut Context<Self>) {
        let c = !self.layout.right_collapsed();
        self.layout.set_right_collapsed(c);
        cx.notify();
    }

    /// サイドバーのたたむ／開くボタン。左右どちらも、アイコンの列の上端にこの部品を置く。
    /// 矢印は押したときにパネルが動く向き（左: 畳む «・開く »、右: 畳む »・開く «）。
    pub(super) fn bar_toggle(&self, edge: Edge, cx: &mut Context<Self>) -> impl IntoElement {
        let (id, collapsed) = match edge {
            Edge::Left => ("side-toggle", self.layout.left_collapsed()),
            Edge::Right => ("right-toggle", self.layout.right_collapsed()),
        };
        let arrow = match (edge, collapsed) {
            (Edge::Left, false) | (Edge::Right, true) => "«",
            (Edge::Left, true) | (Edge::Right, false) => "»",
        };
        div()
            .id(id)
            .flex()
            .flex_col()
            .items_center()
            .gap(px(2.))
            .w_full()
            .py_2()
            .mb_1()
            .border_b_1()
            .border_color(theme::border())
            .cursor_pointer()
            .text_color(theme::dim())
            .hover(|d| d.text_color(theme::text()).bg(theme::card_hover()))
            .child(div().text_size(px(16.)).child(arrow))
            .child(div().text_size(px(10.)).child(if collapsed {
                "開く"
            } else {
                "折りたたむ"
            }))
            .on_click(cx.listener(move |this, _, _, cx| match edge {
                Edge::Left => this.toggle_left(cx),
                Edge::Right => this.toggle_right(cx),
            }))
    }

    /// 境目のつまみ。押すとドラッグが始まる。
    pub(super) fn resize_handle(&self, edge: Edge, cx: &mut Context<Self>) -> impl IntoElement {
        let id = match edge {
            Edge::Left => "resize-left",
            Edge::Right => "resize-right",
        };
        let active = self.layout.drag.is_some_and(|d| d.edge == edge);
        div()
            .id(id)
            .w(px(HANDLE_W))
            .h_full()
            .flex_shrink_0()
            .flex()
            .justify_center()
            .cursor(CursorStyle::ResizeLeftRight)
            .when(active, |d| d.bg(theme::accent()))
            .hover(|d| d.bg(theme::accent()))
            // ふだんは他の境目と同じ 1px の線に見せる（色は theme から取り、明暗の切り替えに従う）
            .child(div().w(px(1.)).h_full().bg(theme::border()))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    let ww = f32::from(window.viewport_size().width);
                    this.layout.start(edge, f32::from(e.position.x), ww);
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
    }

    /// ドラッグ中だけ窓全体にかぶせる面。マウスの動きを受けて幅を変え、離したら保存する。
    pub(super) fn resize_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.layout.dragging() {
            return None;
        }
        Some(
            div()
                .id("resize-overlay")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .occlude()
                .cursor(CursorStyle::ResizeLeftRight)
                .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, window, cx| {
                    if e.pressed_button != Some(MouseButton::Left) {
                        // 窓の外で離したなど、離したことを受け取れなかったとき
                        this.layout.finish();
                        cx.notify();
                        return;
                    }
                    let ww = f32::from(window.viewport_size().width);
                    if this.layout.update(f32::from(e.position.x), ww) {
                        cx.notify();
                    }
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseUpEvent, _, cx| {
                        this.layout.finish();
                        cx.notify();
                    }),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseUpEvent, _, cx| {
                        this.layout.finish();
                        cx.notify();
                    }),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> (tempfile::TempDir, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("ui.json");
        (d, p)
    }

    #[test]
    fn defaults_when_missing_or_broken() {
        let (_d, p) = tmp();
        let l = Layout::load(p.clone());
        assert_eq!(l.saved, Saved::default());
        std::fs::write(&p, "{broken").unwrap();
        assert_eq!(Layout::load(p).saved, Saved::default());
    }

    #[test]
    fn saved_values_are_clamped_and_kept() {
        let (_d, p) = tmp();
        std::fs::write(
            &p,
            r#"{"left_width": 5000, "right_width": 10, "left_collapsed": true}"#,
        )
        .unwrap();
        let l = Layout::load(p.clone());
        assert_eq!(l.saved.left_width, LEFT_MAX);
        assert_eq!(l.saved.right_width, RIGHT_MIN);
        assert!(l.left_collapsed());

        let mut l = Layout::load(p.clone());
        l.set_left_collapsed(false);
        l.set_width(Edge::Left, 520.);
        let again = Layout::load(p);
        assert!(!again.left_collapsed());
        assert_eq!(again.saved.left_width, 520.);
    }

    /// サマリーの「未完了だけ」は既定でオフ。切り替えると ui.json に書き、読み直しても（再起動しても）残る。
    /// 前のバージョンの ui.json（この項目が無い）も読め、ほかの値は保つ
    #[test]
    fn summary_unfinished_only_is_saved() {
        let (_d, p) = tmp();
        std::fs::write(&p, r#"{"left_width": 600, "left_collapsed": true}"#).unwrap();
        let mut l = Layout::load(p.clone());
        assert!(!l.summary_unfinished_only());
        l.set_summary_unfinished_only(true);
        let again = Layout::load(p.clone());
        assert!(again.summary_unfinished_only());
        assert_eq!(again.saved.left_width, 600.);
        assert!(again.left_collapsed());
        let mut l = again;
        l.set_summary_unfinished_only(false);
        assert!(!Layout::load(p).summary_unfinished_only());
    }

    #[test]
    fn fit_keeps_center_room() {
        // 広い窓ではそのまま
        assert_eq!(fit(2000., Some(460.), Some(440.)), (460., 440.));
        // 狭い窓では右から縮める
        let (l, r) = fit(1500., Some(460.), Some(440.));
        assert_eq!(l, 460.);
        assert!(l + r + 2. * ACTIVITY_W + 2. * HANDLE_W + CENTER_MIN <= 1500.);
        // もっと狭ければ左も縮めるが、最小値は下回らない
        assert_eq!(fit(600., Some(460.), Some(440.)), (LEFT_MIN, RIGHT_MIN));
        // 最小化・右なしは 0
        assert_eq!(fit(1000., None, None), (0., 0.));
        assert_eq!(fit(1000., Some(460.), None).1, 0.);
    }

    #[test]
    fn drag_changes_width_within_limits() {
        let (_d, p) = tmp();
        let mut l = Layout::load(p.clone());
        l.open_right(RightTab::Projects);
        l.start(Edge::Left, 500., 2400.);
        assert!(l.update(600., 2400.));
        assert_eq!(l.widths(2400.).0, 560.);
        // 最大値で止まる
        l.update(5000., 2400.);
        assert_eq!(l.widths(2400.).0, LEFT_MAX);
        // 最小値で止まる
        l.update(-5000., 2400.);
        assert_eq!(l.widths(2400.).0, LEFT_MIN);
        l.finish();
        assert!(!l.dragging());
        assert_eq!(Layout::load(p.clone()).saved.left_width, LEFT_MIN);

        // 右は左へ動かすと広がる。中央の幅を残すところで止まる
        let mut l = Layout::load(p);
        l.open_right(RightTab::Projects);
        l.start(Edge::Right, 1000., 1800.);
        l.update(0., 1800.);
        let (lw, rw) = l.widths(1800.);
        assert!(lw + rw + 2. * ACTIVITY_W + 2. * HANDLE_W + CENTER_MIN <= 1800.);
        assert!(rw > RIGHT_DEFAULT);
    }

    #[test]
    fn pressing_the_open_right_tab_collapses() {
        let (_d, p) = tmp();
        let mut l = Layout::load(p);
        l.press_right(RightTab::Projects);
        assert!(!l.right_collapsed());
        assert_eq!(l.right_tab(), RightTab::Projects);
        // 別のタブなら切り替える
        l.press_right(RightTab::Detail);
        assert!(!l.right_collapsed());
        assert_eq!(l.right_tab(), RightTab::Detail);
        // 同じタブならたたむ・もう一度で開く
        l.press_right(RightTab::Detail);
        assert!(l.right_collapsed());
        l.press_right(RightTab::Detail);
        assert!(!l.right_collapsed());
    }

    #[test]
    fn right_starts_collapsed_and_detail_restores() {
        let (_d, p) = tmp();
        let mut l = Layout::load(p.clone());
        assert!(l.right_collapsed());
        assert_eq!(l.widths(2000.).1, 0.);

        // 選ぶと詳細を開き、閉じるとたたんだ状態に戻る
        l.show_detail();
        assert!(!l.right_collapsed());
        assert_eq!(l.right_tab(), RightTab::Detail);
        assert!(l.widths(2000.).1 > 0.);
        l.show_detail(); // 別の要素を選び直しても、戻す先は最初のまま
        l.end_detail();
        assert!(l.right_collapsed());
        assert_eq!(l.right_tab(), RightTab::Projects);

        // Project の一覧を開いていたなら、そこへ戻る
        l.open_right(RightTab::Projects);
        l.show_detail();
        l.end_detail();
        assert!(!l.right_collapsed());
        assert_eq!(l.right_tab(), RightTab::Projects);

        // 自動で開いた後に人がたたむ・開くを操作したら、閉じても戻さない
        l.show_detail();
        l.set_right_collapsed(true);
        l.set_right_collapsed(false);
        l.end_detail();
        assert_eq!(l.right_tab(), RightTab::Detail);

        // 右のたたんだ状態は保存しない（次に開くとたたんでいる）
        l.set_width(Edge::Right, 500.);
        let again = Layout::load(p);
        assert!(again.right_collapsed());
        assert_eq!(again.saved.right_width, 500.);
    }
}

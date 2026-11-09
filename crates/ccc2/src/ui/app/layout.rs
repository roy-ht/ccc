//! 左右のパネルの幅と、左のパネルの最小化。
//!
//! - 左のパネル（会話など）と右のパネル（選んだ要素の詳細）は、境目をドラッグして幅を変えられる。
//! - 左のパネルは最小化でき、そのときは左端のアイコンの列だけが残る。
//! - 幅と最小化の状態はアカウントごとに `ui.json` に保存し、次に開いたときも保つ。
//! - 幅には最小値・最大値があり、さらに中央の Task Board が `CENTER_MIN` より細くならないように
//!   窓の幅に合わせて縮める（保存した幅は変えず、表示のときだけ縮める）。

use super::*;
use gpui::{CursorStyle, MouseMoveEvent, MouseUpEvent};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// 左端のアイコンの列の幅。
pub(super) const ACTIVITY_W: f32 = 52.;
pub(super) const LEFT_DEFAULT: f32 = 460.;
pub(super) const LEFT_MIN: f32 = 300.;
pub(super) const LEFT_MAX: f32 = 1000.;
pub(super) const RIGHT_DEFAULT: f32 = 440.;
pub(super) const RIGHT_MIN: f32 = 320.;
pub(super) const RIGHT_MAX: f32 = 1000.;
/// 中央の欄（Project の一覧＋Task Board）に必ず残す幅。
pub(super) const CENTER_MIN: f32 = 520.;
/// 境目のつまみの幅。
const HANDLE_W: f32 = 5.;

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
}

impl Default for Saved {
    fn default() -> Self {
        Saved {
            left_width: LEFT_DEFAULT,
            right_width: RIGHT_DEFAULT,
            left_collapsed: false,
        }
    }
}

pub(super) struct Layout {
    saved: Saved,
    /// 右のパネルを出しているか（描画のたびに決める。ドラッグの計算に使う）
    pub(super) right_shown: bool,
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
            right_shown: false,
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

    pub(super) fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// 表示する幅（左, 右）。窓の幅 `window_w` に合わせ、中央に `CENTER_MIN` を残すよう縮める。
    /// 左が最小化されていれば左は 0、右を出さないなら右は 0。
    pub(super) fn widths(&self, window_w: f32, right_shown: bool) -> (f32, f32) {
        fit(
            window_w,
            (!self.saved.left_collapsed).then_some(self.saved.left_width),
            right_shown.then_some(self.saved.right_width),
        )
    }

    fn start(&mut self, edge: Edge, x: f32, window_w: f32, right_shown: bool) {
        let (l, r) = self.widths(window_w, right_shown);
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
    fn update(&mut self, x: f32, window_w: f32, right_shown: bool) -> bool {
        let Some(d) = self.drag else { return false };
        let (l, r) = self.widths(window_w, right_shown);
        let dx = x - d.start_x;
        let room = |other: f32| window_w - ACTIVITY_W - CENTER_MIN - other - 2. * HANDLE_W;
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
    let mut over = l + r + ACTIVITY_W + handles + CENTER_MIN - window_w;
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
    fn right_shown(&self) -> bool {
        self.layout.right_shown
    }

    pub(super) fn toggle_left(&mut self, cx: &mut Context<Self>) {
        let c = !self.layout.left_collapsed();
        self.layout.set_left_collapsed(c);
        cx.notify();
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
                    let shown = this.right_shown();
                    this.layout.start(edge, f32::from(e.position.x), ww, shown);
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
                    let shown = this.right_shown();
                    if this.layout.update(f32::from(e.position.x), ww, shown) {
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

    #[test]
    fn fit_keeps_center_room() {
        // 広い窓ではそのまま
        assert_eq!(fit(2000., Some(460.), Some(440.)), (460., 440.));
        // 狭い窓では右から縮める
        let (l, r) = fit(1400., Some(460.), Some(440.));
        assert_eq!(l, 460.);
        assert!(l + r + ACTIVITY_W + 2. * HANDLE_W + CENTER_MIN <= 1400.);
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
        l.start(Edge::Left, 500., 2400., true);
        assert!(l.update(600., 2400., true));
        assert_eq!(l.widths(2400., true).0, 560.);
        // 最大値で止まる
        l.update(5000., 2400., true);
        assert_eq!(l.widths(2400., true).0, LEFT_MAX);
        // 最小値で止まる
        l.update(-5000., 2400., true);
        assert_eq!(l.widths(2400., true).0, LEFT_MIN);
        l.finish();
        assert!(!l.dragging());
        assert_eq!(Layout::load(p.clone()).saved.left_width, LEFT_MIN);

        // 右は左へ動かすと広がる。中央の幅を残すところで止まる
        let mut l = Layout::load(p);
        l.start(Edge::Right, 1000., 1800., true);
        l.update(0., 1800., true);
        let (lw, rw) = l.widths(1800., true);
        assert!(lw + rw + ACTIVITY_W + 2. * HANDLE_W + CENTER_MIN <= 1800.);
        assert!(rw > RIGHT_DEFAULT);
    }
}

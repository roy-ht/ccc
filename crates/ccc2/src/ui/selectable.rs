//! マウスで選んでコピーできる文字。
//!
//! gpui の文字（`div().child("…")`）には選ぶ仕組みが無いので、会話の欄のために自前で持つ。
//! - 描くたびに、選べる文字のまとまり（`SelText`）を表示の順に `Selection` へ登録する
//! - 各まとまりは前回描いた形（`TextLayout`）を持ち、マウスの位置から何文字目かを求める
//! - 選んでいる範囲は「まとまりの鍵（並びの順）と文字の位置」の組 2 つで持つ。
//!   鍵は表示の順に増える値なので、新しい発言が足されても選んだ範囲はずれない
//! - 見えている所だけを描く欄（会話の欄。gpui の list）では `Selection::keyed` を使う。
//!   まとまりを描く順が表示の順とは限らないので、鍵の順に並べ直し、同じ鍵は後から描いたもので置き換える。
//!   見えていないまとまりは `declare` で形の無いまま足せる（すべて選ぶ・コピーで、見えていない所の文字も写すため）

use super::markdown::{Rich, Style};
use super::theme;
use gpui::{
    App, Bounds, Element, ElementId, FontStyle, FontWeight, GlobalElementId, InspectorElementId,
    IntoElement, KeyBinding, LayoutId, Pixels, Point, SharedString, StrikethroughStyle, StyledText,
    TextLayout, TextRun, TextStyle, UnderlineStyle, Window, actions, px,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

actions!(selectable, [CopySelection, SelectAllText]);

/// 選べる文字の欄（key_context が `Selectable`）のキー。
pub fn bind_keys(cx: &mut App) {
    let ctx = Some("Selectable");
    cx.bind_keys([
        KeyBinding::new("cmd-c", CopySelection, ctx),
        KeyBinding::new("cmd-a", SelectAllText, ctx),
    ]);
}

/// まとまりの鍵（表示の順に増える）。発言の番号と、その中の通し番号。
pub type Key = (i64, u32);

/// 選んだ範囲の端。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pos {
    pub key: Key,
    pub idx: usize,
}

struct Seg {
    key: Key,
    text: SharedString,
    /// コピーするとき、前のまとまりとの間に入れる文字（改行・タブなど）
    sep: &'static str,
    /// コピーするとき、まとまりの頭から選んでいれば前に付ける文字（箇条書きの印など）
    prefix: String,
    links: Vec<(Range<usize>, String)>,
    /// 前回描いた形（描き終わったものだけが入る）
    slot: Rc<RefCell<Option<TextLayout>>>,
}

#[derive(Default)]
struct Inner {
    segs: Vec<Seg>,
    anchor: Option<Pos>,
    head: Option<Pos>,
    dragging: bool,
    moved: bool,
    /// `auto` で配る鍵の次の通し番号（描き始めに 0 へ戻す）
    auto_seq: u32,
    /// 鍵の順に並べ、同じ鍵を置き換えるか（`Selection::keyed`）
    keyed: bool,
    /// keyed のとき: 鍵から `segs` の位置
    index: HashMap<Key, usize>,
    /// keyed のとき: `segs` が鍵の順に並んでいないかもしれない
    unsorted: bool,
    /// `declare` の間か（すでにある鍵は置き換えない）
    declaring: bool,
}

/// 選んでいる範囲と、選べる文字の一覧。
#[derive(Clone, Default)]
pub struct Selection(Rc<RefCell<Inner>>);

impl Selection {
    /// 見えている所だけを描く欄の版（描く順が表示の順でなくてよい。鍵の順を表示の順とみなす）。
    pub fn keyed() -> Selection {
        let s = Selection::default();
        s.0.borrow_mut().keyed = true;
        s
    }

    /// 描き始めに呼ぶ（前回の一覧を捨てる）。
    pub fn begin(&self) {
        let mut inner = self.0.borrow_mut();
        inner.segs.clear();
        inner.index.clear();
        inner.unsorted = false;
        inner.auto_seq = 0;
    }

    /// 見えていないまとまりを足す間（`f` の中で作った `SelText` は描かなくてよい）。
    /// すでに描いて登録した鍵は置き換えない（描いた形を残す）。keyed のときだけ意味がある。
    pub fn declare(&self, f: impl FnOnce()) {
        self.0.borrow_mut().declaring = true;
        f();
        self.0.borrow_mut().declaring = false;
    }

    /// keyed のとき、`segs` を鍵の順に並べ直す（問い合わせの前に呼ぶ）。
    fn normalize(&self) {
        let mut inner = self.0.borrow_mut();
        if !inner.unsorted {
            return;
        }
        inner.segs.sort_by_key(|s| s.key);
        let index = inner
            .segs
            .iter()
            .enumerate()
            .map(|(i, s)| (s.key, i))
            .collect();
        inner.index = index;
        inner.unsorted = false;
    }

    /// 鍵を描く順の通し番号で配る版（詳細の欄のように、まとまりに決まった番号が無い所で使う）。
    /// 同じ並びで描き直せば鍵も同じになるので、描き直しても選んだ範囲は残る。
    pub fn auto(&self, rich: &Rich, sep: &'static str) -> SelText {
        let key = {
            let mut inner = self.0.borrow_mut();
            let n = inner.auto_seq;
            inner.auto_seq += 1;
            (0, n)
        };
        self.text(key, rich, sep, "")
    }

    /// 選べる文字のまとまりを作る（表示の順に呼ぶこと）。
    pub fn text(&self, key: Key, rich: &Rich, sep: &'static str, prefix: &str) -> SelText {
        let mut inner = self.0.borrow_mut();
        let sel = Self::range_of(&inner, key, &rich.text);
        let slot = Rc::new(RefCell::new(None));
        let text = SharedString::from(rich.text.clone());
        let seg = Seg {
            key,
            text: text.clone(),
            sep,
            prefix: prefix.to_string(),
            links: rich.links.clone(),
            slot: slot.clone(),
        };
        if !inner.keyed {
            inner.segs.push(seg);
        } else if let Some(&i) = inner.index.get(&key) {
            // 同じ鍵を描き直した（後から描いた形を使う）。見えていない所を足している間は置き換えない
            if !inner.declaring {
                inner.segs[i] = seg;
            }
        } else {
            if inner.segs.last().is_some_and(|l| l.key > key) {
                inner.unsorted = true;
            }
            let i = inner.segs.len();
            inner.index.insert(key, i);
            inner.segs.push(seg);
        }
        SelText {
            text,
            runs: rich.runs.clone(),
            sel,
            slot,
            inner: None,
        }
    }

    fn ordered(inner: &Inner) -> Option<(Pos, Pos)> {
        let (a, h) = (inner.anchor?, inner.head?);
        Some(if a <= h { (a, h) } else { (h, a) })
    }

    /// `text` のうち選んでいる範囲。端は `text` の文字の境目に合わせる
    /// （TUI の画面の行のように、同じ鍵のまま中身が変わると、前の中身で選んだ位置が
    /// 文字の途中に当たることがある）。
    fn range_of(inner: &Inner, key: Key, text: &str) -> Option<Range<usize>> {
        let (s, e) = Self::ordered(inner)?;
        if key < s.key || key > e.key {
            return None;
        }
        let len = text.len();
        let start = if key == s.key {
            floor_char(text, s.idx)
        } else {
            0
        };
        let end = if key == e.key {
            floor_char(text, e.idx)
        } else {
            len
        };
        (start < end).then_some(start..end)
    }

    pub fn is_dragging(&self) -> bool {
        self.0.borrow().dragging
    }

    pub fn clear(&self) {
        let mut inner = self.0.borrow_mut();
        inner.anchor = None;
        inner.head = None;
        inner.dragging = false;
    }

    /// 押したとき。Shift を押していれば今の範囲を広げる。
    pub fn mouse_down(&self, p: Point<Pixels>, shift: bool) {
        let hit = self.hit(p);
        let mut inner = self.0.borrow_mut();
        if shift && inner.anchor.is_some() {
            inner.head = hit.or(inner.head);
        } else {
            inner.anchor = hit;
            inner.head = hit;
        }
        inner.dragging = hit.is_some();
        inner.moved = false;
    }

    /// 動かしたとき。描き直しが要れば true。
    pub fn mouse_move(&self, p: Point<Pixels>) -> bool {
        if !self.0.borrow().dragging {
            return false;
        }
        let Some(hit) = self.hit(p) else {
            return false;
        };
        let mut inner = self.0.borrow_mut();
        if inner.head == Some(hit) {
            return false;
        }
        inner.head = Some(hit);
        inner.moved = true;
        true
    }

    /// 離したとき。動かさずに離したところがリンクなら、その行き先を返す。
    pub fn mouse_up(&self, p: Point<Pixels>) -> Option<String> {
        self.normalize();
        let (moved, was) = {
            let mut inner = self.0.borrow_mut();
            let was = inner.dragging;
            inner.dragging = false;
            (inner.moved, was)
        };
        if !was || moved {
            return None;
        }
        let hit = self.hit(p)?;
        let inner = self.0.borrow();
        let seg = inner.segs.iter().find(|s| s.key == hit.key)?;
        // 文字の上で押したときだけ（行の右の余白などはリンクにしない）
        let layout = seg.slot.borrow().clone()?;
        layout.index_for_position(p).ok()?;
        seg.links
            .iter()
            .find(|(r, _)| r.start <= hit.idx && hit.idx < r.end)
            .map(|(_, u)| u.clone())
    }

    /// 最後に押してから離すまでの間に、なぞって範囲を選んだか（押した所の行を開く操作を、
    /// なぞって選んだときには行わないために使う）。
    pub fn dragged(&self) -> bool {
        self.0.borrow().moved
    }

    /// その位置の文字がリンクなら、その行き先（文字の上にあるときだけ）。
    pub fn link_at(&self, p: Point<Pixels>) -> Option<String> {
        self.normalize();
        let inner = self.0.borrow();
        inner.segs.iter().find_map(|seg| {
            let layout = seg.slot.borrow().clone()?;
            let idx = layout.index_for_position(p).ok()?;
            seg.links
                .iter()
                .find(|(r, _)| r.start <= idx && idx < r.end)
                .map(|(_, u)| u.clone())
        })
    }

    /// 全部を選ぶ。
    pub fn select_all(&self) {
        self.normalize();
        let mut inner = self.0.borrow_mut();
        let (Some(first), Some(last)) = (inner.segs.first(), inner.segs.last()) else {
            return;
        };
        let (a, h) = (
            Pos {
                key: first.key,
                idx: 0,
            },
            Pos {
                key: last.key,
                idx: last.text.len(),
            },
        );
        inner.anchor = Some(a);
        inner.head = Some(h);
    }

    /// 範囲を決めて選ぶ（画面確認の命令・テスト用）。
    pub fn set_range(&self, anchor: Pos, head: Pos) {
        let mut inner = self.0.borrow_mut();
        inner.anchor = Some(anchor);
        inner.head = Some(head);
        inner.dragging = false;
    }

    /// 選んでいる文字があるか。
    pub fn has_selection(&self) -> bool {
        self.selected_keys().is_some()
    }

    /// 選んでいる文字がかかる、最初と最後のまとまりの鍵（引用で元の文字の行を求めるため）。
    pub fn selected_keys(&self) -> Option<(Key, Key)> {
        self.normalize();
        let inner = self.0.borrow();
        let mut it = inner
            .segs
            .iter()
            .filter(|s| Self::range_of(&inner, s.key, &s.text).is_some())
            .map(|s| s.key);
        let first = it.next()?;
        let last = it.next_back().unwrap_or(first);
        Some((first, last))
    }

    /// 選んでいる文字がかかる、すべてのまとまりの鍵（表示の順）。
    pub fn selected_key_list(&self) -> Vec<Key> {
        self.normalize();
        let inner = self.0.borrow();
        inner
            .segs
            .iter()
            .filter(|s| Self::range_of(&inner, s.key, &s.text).is_some())
            .map(|s| s.key)
            .collect()
    }

    /// その位置が、選んでいる文字のかかるまとまりの上か（右クリックで選んだ文字に対する操作を出すか決める）。
    /// まとまりの枠（段落の幅いっぱい）の中なら上とみなす。
    pub fn over_selection(&self, p: Point<Pixels>) -> bool {
        self.normalize();
        let inner = self.0.borrow();
        inner.segs.iter().any(|s| {
            Self::range_of(&inner, s.key, &s.text).is_some()
                && s.slot
                    .borrow()
                    .as_ref()
                    .is_some_and(|l| l.bounds().contains(&p))
        })
    }

    /// 選んでいる文字（コピー用）。
    pub fn selected_text(&self) -> Option<String> {
        self.normalize();
        let inner = self.0.borrow();
        let mut out = String::new();
        let mut first = true;
        for seg in &inner.segs {
            let Some(r) = Self::range_of(&inner, seg.key, &seg.text) else {
                continue;
            };
            if !first {
                out.push_str(seg.sep);
            }
            if r.start == 0 {
                out.push_str(&seg.prefix);
            }
            out.push_str(&seg.text[r]);
            first = false;
        }
        (!out.is_empty()).then_some(out)
    }

    /// マウスの位置にある文字。まとまりの外なら、いちばん近いまとまりの端。
    fn hit(&self, p: Point<Pixels>) -> Option<Pos> {
        self.normalize();
        let inner = self.0.borrow();
        let laid: Vec<(&Seg, TextLayout)> = inner
            .segs
            .iter()
            .filter_map(|s| s.slot.borrow().clone().map(|l| (s, l)))
            .collect();
        let pos = |s: &Seg, l: &TextLayout| {
            let idx = match l.index_for_position(p) {
                Ok(i) | Err(i) => i,
            };
            Pos {
                key: s.key,
                idx: floor_char(&s.text, idx),
            }
        };
        // 同じ高さにあるもの（表の枠が横に並ぶ）のうち、横にいちばん近いもの
        let mut best: Option<(Pixels, Pos)> = None;
        for (s, l) in &laid {
            let b = l.bounds();
            if p.y < b.top() || p.y > b.bottom() {
                continue;
            }
            let dx = if p.x < b.left() {
                b.left() - p.x
            } else if p.x > b.right() {
                p.x - b.right()
            } else {
                px(0.)
            };
            if best.is_none_or(|(d, _)| dx < d) {
                best = Some((dx, pos(s, l)));
            }
        }
        if let Some((_, hit)) = best {
            return Some(hit);
        }
        // 間の余白: 上にある最後のまとまりの終わり（いちばん上より上なら最初の頭）
        match laid.iter().rev().find(|(_, l)| l.bounds().bottom() < p.y) {
            Some((s, _)) => Some(Pos {
                key: s.key,
                idx: s.text.len(),
            }),
            None => laid.first().map(|(s, _)| Pos { key: s.key, idx: 0 }),
        }
    }
}

fn floor_char(s: &str, mut i: usize) -> usize {
    i = i.min(s.len());
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// 飾りと選んだ範囲から、文字の描き方の並びを作る。
fn to_runs(
    len: usize,
    runs: &[(usize, Style)],
    sel: Option<&Range<usize>>,
    base: &TextStyle,
) -> Vec<TextRun> {
    let mut cuts: Vec<usize> = vec![0, len];
    let mut at = 0;
    for (n, _) in runs {
        at += n;
        cuts.push(at.min(len));
    }
    if let Some(r) = sel {
        cuts.push(r.start.min(len));
        cuts.push(r.end.min(len));
    }
    cuts.sort_unstable();
    cuts.dedup();
    let style_at = |i: usize| {
        let mut at = 0;
        for (n, st) in runs {
            if i < at + n {
                return *st;
            }
            at += n;
        }
        Style::default()
    };
    cuts.windows(2)
        .map(|w| {
            let st = style_at(w[0]);
            let selected = sel.is_some_and(|r| r.start <= w[0] && w[0] < r.end);
            let mut font = base.font();
            if st.bold {
                font.weight = FontWeight::BOLD;
            }
            if st.italic {
                font.style = FontStyle::Italic;
            }
            if st.code {
                font.family = theme::mono().into();
            }
            let color = if st.link {
                theme::accent().into()
            } else if st.inverse {
                // 反転: 地の色の文字を、文字の色の地に描く
                theme::input_bg().into()
            } else if let Some(t) = st.syn {
                theme::syntax(t).into()
            } else {
                base.color
            };
            TextRun {
                len: w[1] - w[0],
                font,
                color,
                background_color: if selected {
                    Some(theme::selection().into())
                } else if st.inverse {
                    Some(base.color)
                } else if st.code {
                    Some(theme::card().into())
                } else {
                    None
                },
                underline: st.link.then_some(UnderlineStyle {
                    color: Some(color),
                    thickness: px(1.),
                    wavy: false,
                }),
                // 外の要素の取り消し線（`line_through()`。訂正した発言など）も引き継ぐ
                strikethrough: (st.strike || base.strikethrough.is_some()).then_some(
                    StrikethroughStyle {
                        color: Some(color),
                        thickness: px(1.),
                    },
                ),
            }
        })
        .collect()
}

/// 選べる文字のまとまり（中身は gpui の `StyledText`）。
pub struct SelText {
    text: SharedString,
    runs: Vec<(usize, Style)>,
    sel: Option<Range<usize>>,
    slot: Rc<RefCell<Option<TextLayout>>>,
    inner: Option<StyledText>,
}

impl IntoElement for SelText {
    type Element = Self;
    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for SelText {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let runs = to_runs(
            self.text.len(),
            &self.runs,
            self.sel.as_ref(),
            &window.text_style(),
        );
        let mut inner = StyledText::new(self.text.clone()).with_runs(runs);
        let r = inner.request_layout(id, inspector_id, window, cx);
        self.inner = Some(inner);
        r
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(inner) = self.inner.as_mut() {
            inner.prepaint(id, inspector_id, bounds, state, window, cx);
            *self.slot.borrow_mut() = Some(inner.layout().clone());
        }
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut (),
        prepaint: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(inner) = self.inner.as_mut() {
            inner.paint(id, inspector_id, bounds, state, prepaint, window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_and_copy_without_layout() {
        let s = Selection::default();
        s.begin();
        let a = Rich::plain("あいう");
        let b = Rich::plain("xyz");
        let _ = s.text((1, 0), &a, "\n\n", "");
        let _ = s.text((1, 1), &b, "\n", "• ");
        {
            let mut i = s.0.borrow_mut();
            i.anchor = Some(Pos {
                key: (1, 1),
                idx: 3,
            });
            i.head = Some(Pos {
                key: (1, 0),
                idx: 3,
            });
        }
        assert_eq!(s.selected_text().as_deref(), Some("いう\n• xyz"));
        s.select_all();
        assert_eq!(s.selected_text().as_deref(), Some("あいう\n• xyz"));
        // 描き直しても、鍵が同じなら範囲は残る
        s.begin();
        let t = s.text((1, 1), &b, "\n", "");
        assert_eq!(t.sel, Some(0..3));
        s.clear();
        assert_eq!(s.selected_text(), None);
    }

    #[test]
    fn keyed_orders_by_key_and_declares_hidden_parts() {
        // 見えている所だけを描く欄: 描く順は表示の順でなくてよく、同じ鍵は置き換える
        let s = Selection::keyed();
        s.begin();
        let _ = s.text((3, 1), &Rich::plain("c"), "\n", "");
        let _ = s.text((1, 1), &Rich::plain("a"), "\n", "");
        let _ = s.text((3, 1), &Rich::plain("c2"), "\n", "");
        s.select_all();
        assert_eq!(s.selected_text().as_deref(), Some("a\nc2"));
        // 見えていない所を足す: すでにある鍵は置き換えない
        s.declare(|| {
            let _ = s.text((2, 1), &Rich::plain("b"), "\n", "");
            let _ = s.text((3, 1), &Rich::plain("ignored"), "\n", "");
        });
        s.select_all();
        assert_eq!(s.selected_text().as_deref(), Some("a\nb\nc2"));
        assert_eq!(s.selected_key_list(), vec![(1, 1), (2, 1), (3, 1)]);
    }

    #[test]
    fn range_snaps_to_char_boundary_when_text_changes() {
        // 同じ鍵のまま中身が変わり、前に選んだ位置が文字の途中に当たる（TUI の画面の行）
        let s = Selection::default();
        s.begin();
        let _ = s.text((0, 0), &Rich::plain("abcdef"), "\n", "");
        {
            let mut i = s.0.borrow_mut();
            i.anchor = Some(Pos {
                key: (0, 0),
                idx: 1,
            });
            i.head = Some(Pos {
                key: (0, 0),
                idx: 5,
            });
        }
        s.begin();
        let t = s.text((0, 0), &Rich::plain("あいう"), "\n", "");
        assert_eq!(t.sel, Some(0..3));
        assert_eq!(s.selected_text().as_deref(), Some("あ"));
        // 描き方の並びも文字の境目で切れる（gpui の StyledText が受け付ける）
        let runs = to_runs(t.text.len(), &t.runs, t.sel.as_ref(), &TextStyle::default());
        let _ = StyledText::new(t.text).with_runs(runs);
    }

    #[test]
    fn auto_keys_follow_draw_order() {
        // 詳細の欄: 描く順の通し番号が鍵。描き直しても同じ並びなら、選んだ範囲は残る
        let s = Selection::default();
        let draw = |s: &Selection| {
            s.begin();
            let a = s.auto(&Rich::plain("Epic #45"), "\n");
            let b = s.auto(&Rich::plain("目的"), "\n");
            let c = s.auto(&Rich::plain("優先度"), "\n");
            let d = s.auto(&Rich::plain("高"), "\t");
            (a, b, c, d)
        };
        draw(&s);
        s.set_range(
            Pos {
                key: (0, 0),
                idx: 0,
            },
            Pos {
                key: (0, 3),
                idx: 3,
            },
        );
        assert_eq!(
            s.selected_text().as_deref(),
            Some("Epic #45\n目的\n優先度\t高")
        );
        let (_, b, _, _) = draw(&s);
        assert_eq!(b.sel, Some(0..6));
        assert!(!s.dragged());
    }

    #[test]
    fn links_are_copied_as_shown() {
        // 番号のリンク（#45）は飾りと行き先だけで、写す文字は見えているとおり
        let s = Selection::default();
        s.begin();
        let mut r = Rich::plain("Epic #45 を見て");
        r.links.push((5..8, "ccc2:epic:45".into()));
        let _ = s.auto(&r, "\n");
        s.select_all();
        assert_eq!(s.selected_text().as_deref(), Some("Epic #45 を見て"));
        // 描いていない（形が無い）ときは、位置からリンクを引かない
        assert_eq!(s.link_at(gpui::point(px(0.), px(0.))), None);
    }

    #[test]
    fn runs_split_at_selection() {
        let base = TextStyle::default();
        let st = [
            (3usize, Style::default()),
            (
                3,
                Style {
                    bold: true,
                    ..Default::default()
                },
            ),
        ];
        let r = to_runs(6, &st, Some(&(2..4)), &base);
        let lens: Vec<usize> = r.iter().map(|r| r.len).collect();
        assert_eq!(lens, vec![2, 1, 1, 2]);
        assert!(r[1].background_color.is_some() && r[2].background_color.is_some());
        assert!(r[0].background_color.is_none());
        assert_eq!(r[2].font.weight, FontWeight::BOLD);
    }
}

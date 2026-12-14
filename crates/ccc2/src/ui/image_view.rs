//! 画像をその場で表示する（会話の欄・レビュー依頼・Explorer のプレビュー）と、押したときの原寸の窓。
//!
//! - その場の表示は、置いた欄の幅に収まる大きさに縮める（拡大はしない）。高さにも上限を置く
//! - 大きさはファイルの頭から読んだ縦横で先に決める（読み込みの後に高さが変わって、読んでいる位置がずれないように）
//! - 読めない画像・大きすぎる画像は、画像を読まずに理由を 1 行で出す（押すと Finder で場所を示す）
//! - どのファイルを読んでよいかは呼ぶ側が決める（会話の欄は `chat_image_roots`、Explorer は根の中だけ）

use crate::ui::theme;
use gpui::{
    App, Bounds, Context, ObjectFit, SharedString, Window, WindowBounds, WindowOptions, div, img,
    prelude::*, px, size,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

/// 画像として扱う拡張子。
pub const IMAGE_EXT: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "ico", "tiff",
];

/// その場で表示するファイルの大きさの上限（これより大きいものは読まない）。
pub const MAX_BYTES: u64 = 30 * 1024 * 1024;
/// その場で表示する画素の数の上限（読み込むと 1 画素 4 バイトのメモリを使う）。
pub const MAX_PIXELS: u64 = 40_000_000;

/// 拡張子が画像か。
pub fn is_image_path(p: &str) -> bool {
    Path::new(p)
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .is_some_and(|e| IMAGE_EXT.contains(&e.as_str()))
}

/// 画像を読む前に調べた結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probe {
    /// 表示できる（縦横が分かれば入れる。SVG など頭から分からないものは None）
    Ok(Option<(u32, u32)>),
    /// 大きすぎる（理由）
    TooLarge(String),
    /// 読めない（理由）
    Unreadable(String),
}

type Cache = HashMap<PathBuf, (Option<SystemTime>, u64, Probe)>;
static CACHE: Mutex<Option<Cache>> = Mutex::new(None);

/// 画像を調べる（ファイルの大きさ・縦横。描くたびに呼ぶので、更新日時と大きさが同じなら前の結果を使う）。
pub fn probe(path: &Path) -> Probe {
    let meta = match std::fs::metadata(path) {
        Ok(m) if m.is_file() => m,
        Ok(_) => return Probe::Unreadable("ファイルではありません".into()),
        Err(_) => return Probe::Unreadable("見つかりません".into()),
    };
    let (mtime, len) = (meta.modified().ok(), meta.len());
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let cache = cache.get_or_insert_with(HashMap::new);
    if let Some((m, l, p)) = cache.get(path)
        && *m == mtime
        && *l == len
    {
        return p.clone();
    }
    let p = probe_file(path, len, MAX_PIXELS);
    // 見る画像の数は多くないが、増え続けないようにする
    if cache.len() > 512 {
        cache.clear();
    }
    cache.insert(path.to_path_buf(), (mtime, len, p.clone()));
    p
}

/// ファイルの印（更新日時と大きさ。無ければ None）。
type Stamp = Option<(Option<SystemTime>, u64)>;

fn stamp_of(path: &Path) -> Stamp {
    std::fs::metadata(path)
        .ok()
        .map(|m| (m.modified().ok(), m.len()))
}

/// 「読み直す」の回数（増えたら、画像をすべて読み直す）。
static GENERATION: AtomicU64 = AtomicU64::new(0);
/// 画像ごとに、前に読んだときの印と回数。
static LOADED: Mutex<Option<HashMap<PathBuf, (Stamp, u64)>>> = Mutex::new(None);

/// 表示しているすべての画像を、次に描くときにファイルから読み直させる（「読み直す」から呼ぶ）。
pub fn reload_all() {
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

/// 前に読んだときからファイルが変わった（または「読み直す」が押された）か。呼ぶと今の印を覚える。
/// 覚えの無いもの（初めて見る・覚えを捨てた後）も true にする（gpui の側に何も無ければ捨てても何も起きない）。
fn changed_since_loaded(path: &Path, stamp: Stamp) -> bool {
    let generation = GENERATION.load(Ordering::Relaxed);
    let mut map = LOADED.lock().unwrap_or_else(|e| e.into_inner());
    let map = map.get_or_insert_with(HashMap::new);
    let changed = map
        .get(path)
        .is_none_or(|(s, g)| *s != stamp || *g != generation);
    if changed {
        // 見る画像の数は多くないが、増え続けないようにする
        if map.len() > 512 {
            map.clear();
        }
        map.insert(path.to_path_buf(), (stamp, generation));
    }
    changed
}

/// ファイルの画像を描く元。gpui は画像をパスだけを鍵にして、アプリを終えるまで持ち続ける
/// （同じ名前で作り直したファイルでも、最初に読んだ中身を出し続ける）。
/// そこで描くたびにファイルの更新日時と大きさを確かめ、変わっていれば（または「読み直す」が押されていれば）
/// gpui の持っている分を捨ててから読ませる。
pub fn source(path: &Path) -> gpui::ImageSource {
    let path: std::sync::Arc<Path> = path.into();
    gpui::ImageSource::Custom(std::sync::Arc::new(move |window, cx| {
        let res = gpui::Resource::Path(path.clone());
        if changed_since_loaded(&path, stamp_of(&path)) {
            if let Some(Ok(old)) = cx.cached_asset::<gpui::ImgResourceLoader>(&res) {
                cx.drop_image(old, Some(window));
            }
            cx.remove_asset::<gpui::ImgResourceLoader>(&res);
        }
        window.get_asset::<gpui::ImgResourceLoader>(&res, cx)
    }))
}

fn probe_file(path: &Path, len: u64, max_pixels: u64) -> Probe {
    if len == 0 {
        return Probe::Unreadable("空のファイルです".into());
    }
    if len > MAX_BYTES {
        return Probe::TooLarge(format!("{} あります", human_bytes(len)));
    }
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if ext == "svg" {
        return Probe::Ok(None);
    }
    let dims = image::ImageReader::open(path)
        .and_then(|r| r.with_guessed_format())
        .map_err(|e| e.to_string())
        .and_then(|r| r.into_dimensions().map_err(|e| e.to_string()));
    match dims {
        Ok((w, h)) if w == 0 || h == 0 => Probe::Unreadable("大きさが 0 です".into()),
        Ok((w, h)) if w as u64 * h as u64 > max_pixels => {
            Probe::TooLarge(format!("{w}×{h} 画素あります"))
        }
        Ok((w, h)) => Probe::Ok(Some((w, h))),
        Err(_) => Probe::Unreadable("画像として読めません".into()),
    }
}

fn human_bytes(n: u64) -> String {
    if n >= 1024 * 1024 {
        format!("{:.1} MB", n as f64 / 1024.0 / 1024.0)
    } else {
        format!("{} KB", n.div_ceil(1024))
    }
}

/// その場に表示する幅の上限（縦が `max_h` を超えないよう、縦長の画像は幅を絞る）。
pub fn fit_width(w: u32, h: u32, max_h: f32) -> f32 {
    let (w, h) = (w as f32, h as f32);
    w.min(w * max_h / h)
}

/// その場に表示する画像（押すと原寸の窓を開く）。`max_h` は高さの上限。
/// 縦横が分かっていれば、置いた欄の幅に収まるよう縦横の比を保って縮め（拡大はしない）、読み込む前から場所を取る。
pub fn thumb(id: impl Into<SharedString>, path: &Path, alt: &str, max_h: f32) -> gpui::AnyElement {
    let id: SharedString = id.into();
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let label = if alt.is_empty() {
        name
    } else {
        alt.to_string()
    };
    let p = path.to_path_buf();
    let probed = probe(path);
    let caption = if matches!(probed, Probe::Ok(_)) {
        format!("{label}（押すと原寸で開きます）")
    } else {
        format!("{label}（押すと Finder で場所を示します）")
    };
    let body: gpui::AnyElement = match probed {
        // SVG は外を指す参照・動く仕組みを取り除いてから描く。色を決めていないものが多いので白い地に置く
        Probe::Ok(_) if is_svg(path) => match crate::ui::diagram::svg_file(path) {
            Ok(fig) => div()
                .p_1()
                .rounded_sm()
                .bg(gpui::rgb(0xffffff))
                .max_w_full()
                .child(crate::ui::diagram::view(&fig, max_h))
                .into_any_element(),
            Err(why) => notice(&format!("🖼 SVG を描けませんでした（{why}）: {label}")),
        },
        Probe::Ok(dims) => {
            let fallback = {
                move || {
                    div()
                        .text_xs()
                        .text_color(theme::warn())
                        .child(format!("🖼 表示できない画像: {label}"))
                        .into_any_element()
                }
            };
            match dims {
                Some((w, h)) => div()
                    .w_full()
                    .max_w(px(fit_width(w, h, max_h)))
                    .aspect_ratio(w as f32 / h as f32)
                    .child(
                        img(source(&p))
                            .size_full()
                            .object_fit(ObjectFit::Contain)
                            .with_fallback(fallback),
                    )
                    .into_any_element(),
                None => img(source(&p))
                    .max_w_full()
                    .max_h(px(max_h))
                    .object_fit(ObjectFit::ScaleDown)
                    .with_fallback(fallback)
                    .into_any_element(),
            }
        }
        Probe::TooLarge(why) => notice(&format!("🖼 大きすぎるので表示しません（{why}）: {label}")),
        Probe::Unreadable(why) => notice(&format!("🖼 表示できない画像（{why}）: {label}")),
    };
    div()
        .id(id)
        .flex()
        .flex_col()
        .gap(px(2.))
        .max_w_full()
        .cursor_pointer()
        .child(body)
        .child(
            div()
                .text_xs()
                .text_color(theme::muted())
                .truncate()
                .child(caption),
        )
        // 押しても文字の選択を始めない
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, _, cx| open(p.clone(), cx))
        .into_any_element()
}

fn is_svg(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("svg"))
}

fn notice(text: &str) -> gpui::AnyElement {
    div()
        .px_2()
        .py_1()
        .rounded_md()
        .border_1()
        .border_color(theme::border())
        .text_xs()
        .text_color(theme::warn())
        .child(text.to_string())
        .into_any_element()
}

/// 画像を別の窓で開く（開いたときは窓に収まる大きさ。ツールバー・キー・ホイール・ピンチで拡大縮小し、ドラッグで動かす）。読めない・大きすぎる画像は Finder で場所を示す。
pub fn open(path: PathBuf, cx: &mut App) {
    let dims = match probe(&path) {
        Probe::Ok(d) => d,
        Probe::TooLarge(_) | Probe::Unreadable(_) => {
            if path.exists() {
                let _ = std::process::Command::new("open")
                    .arg("-R")
                    .arg(&path)
                    .spawn();
            }
            return;
        }
    };
    let svg = is_svg(&path)
        .then(|| crate::ui::diagram::svg_file(&path).ok())
        .flatten();
    let dims = dims.or(svg.as_ref().map(|f| (f.w as u32, f.h as u32)));
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    open_window(name, ImageWindow::new(path, dims, svg), cx);
}

/// 描いた図（mermaid・文書に直接書いた SVG）を原寸で別の窓に開く。
pub fn open_figure(name: String, fig: crate::ui::diagram::Figure, cx: &mut App) {
    let dims = Some((fig.w.round() as u32, fig.h.round() as u32));
    open_window(name, ImageWindow::new(PathBuf::new(), dims, Some(fig)), cx);
}

/// 窓の上のツールバーの高さ。
const TOOLBAR_H: f32 = 34.;
/// 倍率の下限・上限。
const MIN_ZOOM: f32 = 0.02;
const MAX_ZOOM: f32 = 32.;
/// ボタン・キー・ホイールの 1 段の倍率。
const ZOOM_STEP: f32 = 1.25;

/// 窓は画像の大きさ（ただし画面に収まる大きさまで）にツールバーの分を足す。収まらない画像は fit で縮めて開く
fn open_window(name: String, view: ImageWindow, cx: &mut App) {
    let dims = view.dims;
    let (w, h) = dims.map_or((800., 600.), |(w, h)| (w as f32, h as f32));
    let display = cx
        .primary_display()
        .map(|d| d.bounds().size)
        .unwrap_or(size(px(1440.), px(900.)));
    let win = size(
        px((w + 2.).clamp(360., f32::from(display.width) * 0.9)),
        px((h + 2. + TOOLBAR_H).clamp(200., f32::from(display.height) * 0.85)),
    );
    let title = format!(
        "{name}{}",
        dims.map(|(w, h)| format!("（{w}×{h}）"))
            .unwrap_or_default()
    );
    let _ = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, win, cx))),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some(title.into()),
                ..Default::default()
            }),
            ..Default::default()
        },
        |window, cx| {
            let v = cx.new(|cx| ImageWindow {
                focus: Some(cx.focus_handle()),
                ..view
            });
            if let Some(f) = v.read(cx).focus.clone() {
                window.focus(&f, cx);
            }
            v
        },
    );
}

/// 画像の窓の見え方（倍率と、表示の欄の中での画像の左上の位置）。描き方から切り離した計算だけを持つ。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewer {
    /// 画像の原寸（画素）
    img: (f32, f32),
    /// 倍率（1.0 が原寸）
    zoom: f32,
    /// 窓に合わせている（窓の大きさが変わったら合わせ直す）
    fit: bool,
    /// 表示の欄の左上から見た、画像の左上の位置
    offset: (f32, f32),
}

impl Viewer {
    /// 開いたときは fit。
    pub fn new(w: f32, h: f32) -> Self {
        Self {
            img: (w.max(1.), h.max(1.)),
            zoom: 1.,
            fit: true,
            offset: (0., 0.),
        }
    }

    pub fn zoom(&self) -> f32 {
        self.zoom
    }

    pub fn is_fit(&self) -> bool {
        self.fit
    }

    pub fn offset(&self) -> (f32, f32) {
        self.offset
    }

    /// 今の倍率で描く大きさ。
    pub fn scaled(&self) -> (f32, f32) {
        (self.img.0 * self.zoom, self.img.1 * self.zoom)
    }

    /// 窓に収まる倍率（小さな画像は拡大せず原寸のまま）。
    fn fit_zoom(&self, view: (f32, f32)) -> f32 {
        let z = (view.0 / self.img.0).min(view.1 / self.img.1);
        z.clamp(MIN_ZOOM, 1.)
    }

    /// 表示の欄の大きさに合わせて整える（描くたびに呼ぶ）。fit なら合わせ直し、
    /// 欄より小さい向きは真ん中に置き、大きい向きは端に隙間が出ない範囲に収める。
    pub fn layout(&mut self, view: (f32, f32)) {
        if self.fit {
            self.zoom = self.fit_zoom(view);
        }
        let (w, h) = self.scaled();
        self.offset = (
            clamp_axis(self.offset.0, w, view.0),
            clamp_axis(self.offset.1, h, view.1),
        );
    }

    /// 窓に合わせる。
    pub fn set_fit(&mut self, view: (f32, f32)) {
        self.fit = true;
        self.layout(view);
    }

    /// 倍率を決める。`anchor`（表示の欄の中の点）の下にある画像の点を動かさない。
    pub fn zoom_to(&mut self, zoom: f32, anchor: (f32, f32), view: (f32, f32)) {
        let new = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        let r = new / self.zoom;
        self.offset = (
            anchor.0 - (anchor.0 - self.offset.0) * r,
            anchor.1 - (anchor.1 - self.offset.1) * r,
        );
        self.zoom = new;
        self.fit = false;
        self.layout(view);
    }

    /// 倍率を `factor` 倍にする。
    pub fn zoom_by(&mut self, factor: f32, anchor: (f32, f32), view: (f32, f32)) {
        self.zoom_to(self.zoom * factor, anchor, view);
    }

    /// 1 段だけ拡大・縮小する（倍率は 25% などの切りのよい値に寄せない。今の値から 1.25 倍・1/1.25 倍）。
    pub fn step(&mut self, zoom_in: bool, anchor: (f32, f32), view: (f32, f32)) {
        let f = if zoom_in { ZOOM_STEP } else { 1. / ZOOM_STEP };
        self.zoom_by(f, anchor, view);
    }

    /// 画像を動かす（ドラッグ・2 本指のスクロール）。
    pub fn pan(&mut self, dx: f32, dy: f32, view: (f32, f32)) {
        self.offset = (self.offset.0 + dx, self.offset.1 + dy);
        self.layout(view);
    }

    /// 欄より大きく、動かせるか。
    pub fn can_pan(&self, view: (f32, f32)) -> bool {
        let (w, h) = self.scaled();
        w > view.0 + 0.5 || h > view.1 + 0.5
    }
}

/// 1 つの向きの位置を整える（小さいものは真ん中、大きいものは端に隙間を出さない）。
fn clamp_axis(pos: f32, size: f32, view: f32) -> f32 {
    if size <= view {
        ((view - size) / 2.).round()
    } else {
        pos.clamp(view - size, 0.)
    }
}

/// キーの操作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyOp {
    ZoomIn,
    ZoomOut,
    Actual,
    Fit,
}

/// キーを操作にする（⌘ の有る無しは問わない。macOS のプレビューと同じく ⌘0 は原寸、⌘9 は窓に合わせる）。
fn key_op(key: &str) -> Option<KeyOp> {
    match key {
        "+" | "=" | "plus" | "equal" => Some(KeyOp::ZoomIn),
        "-" | "_" | "minus" | "−" => Some(KeyOp::ZoomOut),
        "0" => Some(KeyOp::Actual),
        "9" | "f" => Some(KeyOp::Fit),
        _ => None,
    }
}

/// 打った文字（`key_char`。Shift の付いた文字）を先に見て、無ければキーの名前で決める。
/// JIS 配列の ⌘+ は Shift+`;` なので、`key_char` の無いときの Shift+`;` も拡大にする。
fn keystroke_op(key_char: Option<&str>, key: &str, shift: bool) -> Option<KeyOp> {
    if let Some(op) = key_char.and_then(key_op) {
        return Some(op);
    }
    if shift && key == ";" {
        return Some(KeyOp::ZoomIn);
    }
    key_op(key)
}

/// ホイールの動きを倍率の掛け目にする（上へ回すと拡大）。
fn wheel_factor(dy: f32) -> f32 {
    (dy * 0.01).clamp(-1., 1.).exp()
}

/// 原寸の画像の窓。
pub struct ImageWindow {
    path: PathBuf,
    dims: Option<(u32, u32)>,
    /// SVG は取り除いた後に描いたもの（ファイルを直に読ませない）
    svg: Option<crate::ui::diagram::Figure>,
    /// 倍率と位置（縦横が分からないものは None で、前のとおりスクロールで見る）
    viewer: Option<Viewer>,
    /// ドラッグの始め（マウスの位置・そのときの画像の位置）
    drag: Option<((f32, f32), (f32, f32))>,
    focus: Option<gpui::FocusHandle>,
}

impl ImageWindow {
    fn new(
        path: PathBuf,
        dims: Option<(u32, u32)>,
        svg: Option<crate::ui::diagram::Figure>,
    ) -> Self {
        Self {
            path,
            dims,
            svg,
            viewer: dims.map(|(w, h)| Viewer::new(w as f32, h as f32)),
            drag: None,
            focus: None,
        }
    }

    /// 表示の欄の大きさ（窓からツールバーを除いた分）。
    fn view_size(window: &Window) -> (f32, f32) {
        let s = window.viewport_size();
        (
            f32::from(s.width).max(1.),
            (f32::from(s.height) - TOOLBAR_H).max(1.),
        )
    }

    /// 窓の座標を、表示の欄の中の座標にする。
    fn to_view(p: gpui::Point<gpui::Pixels>) -> (f32, f32) {
        (f32::from(p.x), f32::from(p.y) - TOOLBAR_H)
    }

    fn apply(&mut self, op: KeyOp, window: &Window, cx: &mut Context<Self>) {
        let view = Self::view_size(window);
        let center = (view.0 / 2., view.1 / 2.);
        if let Some(v) = self.viewer.as_mut() {
            match op {
                KeyOp::ZoomIn => v.step(true, center, view),
                KeyOp::ZoomOut => v.step(false, center, view),
                KeyOp::Actual => v.zoom_to(1., center, view),
                KeyOp::Fit => v.set_fit(view),
            }
            cx.notify();
        }
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        use crate::ui::explorer::small_button;
        let (zoom, fit) = self.viewer.map_or((1., false), |v| (v.zoom(), v.is_fit()));
        let button = |id: &str, label: &str, active: bool, op: KeyOp, cx: &mut Context<Self>| {
            small_button(id, label, active)
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, window, cx| this.apply(op, window, cx)))
        };
        div()
            .flex_none()
            .h(px(TOOLBAR_H))
            .px_2()
            .flex()
            .items_center()
            .gap_1()
            .border_b_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .child(button("iv-fit", "窓に合わせる", fit, KeyOp::Fit, cx))
            .child(button(
                "iv-actual",
                "原寸",
                !fit && (zoom - 1.).abs() < 1e-4,
                KeyOp::Actual,
                cx,
            ))
            .child(button("iv-out", "−", false, KeyOp::ZoomOut, cx))
            .child(button("iv-in", "+", false, KeyOp::ZoomIn, cx))
            .child(
                div()
                    .min_w(px(52.))
                    .text_xs()
                    .text_color(theme::muted())
                    .child(format!("{:.0}%", zoom * 100.)),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme::muted())
                    .truncate()
                    .child("⌘+ / ⌘− / ⌘0・ピンチ・⌘ か Ctrl とホイールで拡大縮小、ドラッグで移動"),
            )
            .into_any_element()
    }
}

impl Render for ImageWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let source = match (&self.svg, is_svg(&self.path)) {
            (Some(f), _) => gpui::ImageSource::Render(f.image.clone()),
            (None, true) => {
                return div()
                    .p_4()
                    .text_color(theme::warn())
                    .child("SVG を描けませんでした")
                    .into_any_element();
            }
            (None, false) => source(&self.path),
        };
        let image = img(source).with_fallback(|| {
            div()
                .p_4()
                .text_color(theme::warn())
                .child("表示できない画像です")
                .into_any_element()
        });
        let bg = if self.svg.is_some() {
            gpui::rgb(0xffffff)
        } else {
            theme::bg()
        };
        let toolbar = self.toolbar(cx);
        let root = div()
            .id("image-window")
            .size_full()
            .flex()
            .flex_col()
            .when_some(self.focus.as_ref(), |d, f| d.track_focus(f))
            .on_key_down(cx.listener(|this, e: &gpui::KeyDownEvent, window, cx| {
                let m = &e.keystroke.modifiers;
                // ⌘W などほかの組み合わせは邪魔しない（⌘ と Shift だけを許す）
                if m.control || m.alt {
                    return;
                }
                if let Some(op) =
                    keystroke_op(e.keystroke.key_char.as_deref(), &e.keystroke.key, m.shift)
                {
                    this.apply(op, window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(toolbar);
        // 縦横が分からないものは、前のとおり画像の大きさのまま描いてスクロールで見る
        let Some(mut viewer) = self.viewer else {
            return root
                .child(
                    div()
                        .id("image-scroll")
                        .flex_1()
                        .overflow_scroll()
                        .bg(bg)
                        .child(div().flex_none().child(image)),
                )
                .into_any_element();
        };
        let view = Self::view_size(window);
        viewer.layout(view);
        self.viewer = Some(viewer);
        let (w, h) = viewer.scaled();
        let (ox, oy) = viewer.offset();
        let cursor = if self.drag.is_some() {
            gpui::CursorStyle::ClosedHand
        } else if viewer.can_pan(view) {
            gpui::CursorStyle::OpenHand
        } else {
            gpui::CursorStyle::Arrow
        };
        let stage = div()
            .id("image-stage")
            .relative()
            .flex_1()
            .overflow_hidden()
            .bg(bg)
            .cursor(cursor)
            .child(image.absolute().left(px(ox)).top(px(oy)).w(px(w)).h(px(h)))
            // ⌘ か Ctrl を押しながらのホイールは拡大縮小、そのままなら画像を動かす（macOS のプレビューと同じ）
            .on_scroll_wheel(cx.listener(|this, e: &gpui::ScrollWheelEvent, window, cx| {
                let view = Self::view_size(window);
                let d = e.delta.pixel_delta(px(20.));
                let (dx, dy) = (f32::from(d.x), f32::from(d.y));
                if let Some(v) = this.viewer.as_mut() {
                    if e.modifiers.platform || e.modifiers.control {
                        v.zoom_by(wheel_factor(dy), Self::to_view(e.position), view);
                    } else {
                        v.pan(dx, dy, view);
                    }
                    cx.notify();
                }
            }))
            // トラックパッドのピンチ
            .on_pinch(cx.listener(|this, e: &gpui::PinchEvent, window, cx| {
                let view = Self::view_size(window);
                if let Some(v) = this.viewer.as_mut() {
                    v.zoom_by(
                        (1. + e.delta).clamp(0.5, 2.),
                        Self::to_view(e.position),
                        view,
                    );
                    cx.notify();
                }
            }))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, e: &gpui::MouseDownEvent, window, cx| {
                    if let Some(v) = this.viewer {
                        // ダブルクリックは、窓に合わせると原寸を行き来する
                        if e.click_count == 2 {
                            let view = Self::view_size(window);
                            let mut v = v;
                            if v.is_fit() {
                                v.zoom_to(1., Self::to_view(e.position), view);
                            } else {
                                v.set_fit(view);
                            }
                            this.viewer = Some(v);
                        } else {
                            this.drag = Some((Self::to_view(e.position), v.offset()));
                        }
                        cx.notify();
                    }
                }),
            );
        root.child(stage)
            // ドラッグ中は、マウスが欄の外（ツールバーの上）に出ても動かし続ける
            .on_mouse_move(cx.listener(|this, e: &gpui::MouseMoveEvent, window, cx| {
                let Some((start, origin)) = this.drag else {
                    return;
                };
                if e.pressed_button != Some(gpui::MouseButton::Left) {
                    this.drag = None;
                    cx.notify();
                    return;
                }
                let view = Self::view_size(window);
                let now = Self::to_view(e.position);
                if let Some(v) = this.viewer.as_mut() {
                    let cur = v.offset();
                    v.pan(
                        origin.0 + now.0 - start.0 - cur.0,
                        origin.1 + now.1 - start.1 - cur.1,
                        view,
                    );
                    cx.notify();
                }
            }))
            .on_mouse_up(
                gpui::MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.drag.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up_out(
                gpui::MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.drag.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .into_any_element()
    }
}

/// 会話の文から、画像のファイルを指していそうな文字列を拾う（Markdown の画像・リンクの行き先、
/// 文の中の画像の拡張子で終わるパス）。重なりは除き、出てきた順に返す。URL は拾わない。
pub fn find_image_refs(text: &str, links: &[String]) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut push = |s: &str| {
        let s = s.trim();
        if !s.is_empty() && !s.contains("://") && is_image_path(s) && !out.iter().any(|x| x == s) {
            out.push(s.to_string());
        }
    };
    for l in links {
        push(l);
    }
    for tok in
        text.split(|c: char| c.is_whitespace() || "`'\"()（）「」『』[]<>,、。：;；".contains(c))
    {
        let tok = tok.trim_end_matches(['.', ':', '!', '?']);
        push(tok);
    }
    out
}

/// 拾った文字列をファイルの場所にする。相対パスは `base` から（無ければ `roots` のそれぞれから）、`~/` はホームから。
/// 読んでよい場所（`roots` のどれかの中。シンボリックリンクをたどった先で比べる）の、実在するファイルだけを返す。
pub fn resolve_in_roots(s: &str, base: &Path, roots: &[PathBuf]) -> Option<PathBuf> {
    let s = s.strip_prefix("file://").unwrap_or(s);
    let candidates: Vec<PathBuf> = if let Some(rest) = s.strip_prefix("~/") {
        vec![std::env::var_os("HOME").map(PathBuf::from)?.join(rest)]
    } else if Path::new(s).is_absolute() {
        vec![PathBuf::from(s)]
    } else {
        std::iter::once(base)
            .chain(roots.iter().map(PathBuf::as_path))
            .map(|b| b.join(s))
            .collect()
    };
    let real_roots: Vec<PathBuf> = roots.iter().filter_map(|r| r.canonicalize().ok()).collect();
    candidates.into_iter().find(|p| {
        p.canonicalize()
            .is_ok_and(|real| real.is_file() && real_roots.iter().any(|r| real.starts_with(r)))
    })
}

/// 画像を描く欄の高さの上限（会話の欄・レビュー依頼）。
pub const THUMB_MAX_H: f32 = 420.;

#[cfg(test)]
mod tests {
    use super::*;

    fn png(path: &Path, w: u32, h: u32) {
        image::RgbImage::new(w, h).save(path).unwrap();
    }

    #[test]
    fn probe_reads_size_and_rejects_bad_files() {
        let d = tempfile::tempdir().unwrap();
        let ok = d.path().join("a.png");
        png(&ok, 30, 20);
        assert_eq!(probe(&ok), Probe::Ok(Some((30, 20))));
        let bad = d.path().join("b.png");
        std::fs::write(&bad, b"not a png").unwrap();
        assert!(matches!(probe(&bad), Probe::Unreadable(_)));
        let empty = d.path().join("c.png");
        std::fs::write(&empty, b"").unwrap();
        assert!(matches!(probe(&empty), Probe::Unreadable(_)));
        assert!(matches!(
            probe(&d.path().join("none.png")),
            Probe::Unreadable(_)
        ));
        // 画素の多すぎるもの（頭だけを読んで判定する）
        assert!(matches!(probe_file(&ok, 100, 599), Probe::TooLarge(_)));
        assert_eq!(probe_file(&ok, 100, 600), Probe::Ok(Some((30, 20))));
        assert!(matches!(
            probe_file(&ok, MAX_BYTES + 1, MAX_PIXELS),
            Probe::TooLarge(_)
        ));
        // 書き換えたら読み直す
        png(&ok, 10, 40);
        assert_eq!(probe(&ok), Probe::Ok(Some((10, 40))));
    }

    #[test]
    fn detects_rewritten_image_and_reload() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("fig.png");
        png(&p, 30, 20);
        // 初めて見るもの（gpui の側に残っているかもしれないので捨てさせる）
        assert!(changed_since_loaded(&p, stamp_of(&p)));
        // 変わっていなければ、gpui の持っている分をそのまま使う
        assert!(!changed_since_loaded(&p, stamp_of(&p)));
        assert!(!changed_since_loaded(&p, stamp_of(&p)));
        // 同じ名前のまま作り直したら読み直す（大きさが同じでも更新日時で分かる）
        std::thread::sleep(std::time::Duration::from_millis(20));
        png(&p, 30, 20);
        assert!(changed_since_loaded(&p, stamp_of(&p)));
        assert!(!changed_since_loaded(&p, stamp_of(&p)));
        // 「読み直す」を押したら、変わっていなくても読み直す
        reload_all();
        assert!(changed_since_loaded(&p, stamp_of(&p)));
        assert!(!changed_since_loaded(&p, stamp_of(&p)));
        // 消えた・戻ったも変化として扱う
        std::fs::remove_file(&p).unwrap();
        assert!(changed_since_loaded(&p, stamp_of(&p)));
        png(&p, 10, 10);
        assert!(changed_since_loaded(&p, stamp_of(&p)));
    }

    #[test]
    fn viewer_opens_fit_and_refits_on_resize() {
        // 大きな画像は窓に収まる大きさで開き、真ん中に置く
        let mut v = Viewer::new(4000., 2000.);
        v.layout((800., 600.));
        assert!(v.is_fit());
        assert_eq!(v.zoom(), 0.2);
        assert_eq!(v.scaled(), (800., 400.));
        assert_eq!(v.offset(), (0., 100.));
        assert!(!v.can_pan((800., 600.)));
        // 窓を変えたら合わせ直す
        v.layout((400., 600.));
        assert_eq!(v.zoom(), 0.1);
        // 小さな画像は拡大しない
        let mut s = Viewer::new(100., 50.);
        s.layout((800., 600.));
        assert_eq!(s.zoom(), 1.);
        assert_eq!(s.offset(), (350., 275.));
    }

    #[test]
    fn viewer_zooms_around_anchor_and_leaves_fit() {
        let view = (800., 600.);
        let mut v = Viewer::new(4000., 2000.);
        v.layout(view);
        // 原寸（真ん中を基準）。fit を外れ、窓の大きさが変わっても倍率は保つ
        v.zoom_to(1., (400., 300.), view);
        assert!(!v.is_fit());
        assert_eq!(v.zoom(), 1.);
        // 真ん中の点（画像の 2000, 1000）は真ん中のまま
        assert_eq!(v.offset(), (400. - 2000., 300. - 1000.));
        v.layout((500., 500.));
        assert_eq!(v.zoom(), 1.);
        // 拡大・縮小は 1 段 1.25 倍。上限・下限で止まる
        v.step(true, (0., 0.), view);
        assert!((v.zoom() - 1.25).abs() < 1e-6);
        v.step(false, (0., 0.), view);
        assert!((v.zoom() - 1.).abs() < 1e-6);
        v.zoom_to(1000., (0., 0.), view);
        assert_eq!(v.zoom(), MAX_ZOOM);
        v.zoom_to(0., (0., 0.), view);
        assert_eq!(v.zoom(), MIN_ZOOM);
        // 窓に合わせ直す
        v.set_fit(view);
        assert!(v.is_fit());
        assert_eq!(v.zoom(), 0.2);
    }

    #[test]
    fn viewer_pans_within_edges() {
        let view = (800., 600.);
        let mut v = Viewer::new(2000., 1000.);
        v.layout(view);
        v.zoom_to(1., (0., 0.), view);
        assert_eq!(v.offset(), (0., 0.));
        assert!(v.can_pan(view));
        v.pan(-300., -100., view);
        assert_eq!(v.offset(), (-300., -100.));
        // 端より先へは動かない（隙間を出さない）
        v.pan(-5000., -5000., view);
        assert_eq!(v.offset(), (800. - 2000., 600. - 1000.));
        v.pan(9000., 9000., view);
        assert_eq!(v.offset(), (0., 0.));
    }

    #[test]
    fn keys_and_wheel_map_to_zoom() {
        assert_eq!(key_op("+"), Some(KeyOp::ZoomIn));
        assert_eq!(key_op("="), Some(KeyOp::ZoomIn));
        assert_eq!(key_op("-"), Some(KeyOp::ZoomOut));
        assert_eq!(key_op("0"), Some(KeyOp::Actual));
        assert_eq!(key_op("9"), Some(KeyOp::Fit));
        assert_eq!(key_op("a"), None);
        // 打った文字を先に見る（US の Shift+= は +、JIS の Shift+- は =）
        assert_eq!(keystroke_op(Some("+"), "=", true), Some(KeyOp::ZoomIn));
        assert_eq!(keystroke_op(Some("="), "-", true), Some(KeyOp::ZoomIn));
        // ⌘ を押していて文字の無いとき（JIS の ⌘+ は Shift+;）
        assert_eq!(keystroke_op(None, ";", true), Some(KeyOp::ZoomIn));
        assert_eq!(keystroke_op(None, ";", false), None);
        assert_eq!(keystroke_op(None, "-", false), Some(KeyOp::ZoomOut));
        assert!(wheel_factor(10.) > 1.);
        assert!(wheel_factor(-10.) < 1.);
        assert_eq!(wheel_factor(0.), 1.);
    }

    #[test]
    fn fit_width_never_enlarges_and_limits_height() {
        assert_eq!(fit_width(300, 200, 420.), 300.);
        assert_eq!(fit_width(1000, 2000, 420.), 210.);
    }

    #[test]
    fn finds_image_refs_in_text() {
        let text = "スクショ: /a/b/shot.png と `docs/img/x.JPG`、「c.webp」。URL の https://e.com/y.png と note.md は拾わない。shot.png";
        assert_eq!(
            find_image_refs(text, &["img/z.png".into(), "https://e.com/q.png".into()]),
            vec![
                "img/z.png",
                "/a/b/shot.png",
                "docs/img/x.JPG",
                "c.webp",
                "shot.png"
            ]
        );
    }

    #[test]
    fn resolves_only_inside_roots() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("w");
        std::fs::create_dir_all(root.join("img")).unwrap();
        png(&root.join("img/a.png"), 2, 2);
        let out = d.path().join("secret.png");
        png(&out, 2, 2);
        let roots = vec![root.clone()];
        assert_eq!(
            resolve_in_roots("img/a.png", &root, &roots),
            Some(root.join("img/a.png"))
        );
        let abs = root.join("img/a.png");
        assert!(resolve_in_roots(abs.to_str().unwrap(), Path::new("/"), &roots).is_some());
        // 根の外・.. で出るもの・リンクで外を指すもの・無いものは返さない
        assert_eq!(resolve_in_roots(out.to_str().unwrap(), &root, &roots), None);
        assert_eq!(resolve_in_roots("../secret.png", &root, &roots), None);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&out, root.join("link.png")).unwrap();
            assert_eq!(resolve_in_roots("link.png", &root, &roots), None);
        }
        assert_eq!(resolve_in_roots("img/none.png", &root, &roots), None);
        // 起点に無い相対パスは、読んでよい場所のそれぞれから探す（Main session の作業ディレクトリは Project の外）
        let main = d.path().join("main");
        std::fs::create_dir_all(&main).unwrap();
        assert_eq!(
            resolve_in_roots("img/a.png", &main, &[main.clone(), root.clone()]),
            Some(root.join("img/a.png"))
        );
    }
}

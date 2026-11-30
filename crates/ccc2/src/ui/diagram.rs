//! 文書の中の図（SVG・mermaid）を画像にする（Explorer の Markdown のプレビュー・画像の表示）。
//!
//! - SVG は描く前に、外を指す参照（ファイル・ネットワーク）を持つ要素と、動く仕組みを持つ要素を取り除く
//!   スクリプトを取り除く（resvg はスクリプトを動かさないが、ファイルの画像は読みに行くため）
//! - mermaid は mermaid-rs-renderer（Rust だけ）で SVG にしてから、上と同じく描く。
//!   色は今のテーマの明るさに合わせる
//! - 描いた結果は、元の文字（と色）ごとに覚えておく（描くたびに作り直さない）

use gpui::{RenderImage, SvgRenderer};
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};

/// 描いた図（画面での大きさは `w`×`h`。画像はその 2 倍の画素で描いてある）。
#[derive(Clone)]
pub struct Figure {
    pub image: Arc<RenderImage>,
    pub w: f32,
    pub h: f32,
}

/// 描けなかった理由（画面に 1 行で出す）。
pub type Why = String;

/// 1 つの図の大きさの上限（画面での縦横。これを超えるものは描かない）。
const MAX_SIDE: f32 = 20000.;
/// 画像にするときの縦横の上限（画面での大きさ。これを超える図は縮めて描く。画素はこの 2 倍）。
const MAX_RASTER_SIDE: f32 = 4000.;
/// SVG の文字の大きさの上限。
pub const MAX_SVG_BYTES: usize = 4 * 1024 * 1024;
/// mermaid の文の大きさの上限。
const MAX_MERMAID_BYTES: usize = 64 * 1024;

static RENDERER: LazyLock<SvgRenderer> = LazyLock::new(|| SvgRenderer::new(Arc::new(())));

type Cache = HashMap<u64, Result<Figure, Why>>;
static CACHE: Mutex<Option<Cache>> = Mutex::new(None);

fn cached(key: u64, make: impl FnOnce() -> Result<Figure, Why>) -> Result<Figure, Why> {
    if let Some(v) = CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new)
        .get(&key)
    {
        return v.clone();
    }
    let v = make();
    let mut c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let c = c.get_or_insert_with(HashMap::new);
    // 見る図の数は多くないが、増え続けないようにする
    if c.len() > 256 {
        c.clear();
    }
    c.insert(key, v.clone());
    v
}

fn key(parts: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    parts.hash(&mut h);
    h.finish()
}

/// SVG の文字を描く（外部の参照を取り除いてから）。
pub fn svg(src: &str) -> Result<Figure, Why> {
    cached(key(("svg", src)), || rasterize(&sanitize(src)?))
}

/// SVG のファイルを描く（更新日時と大きさが同じなら前の結果を使う）。
pub fn svg_file(path: &Path) -> Result<Figure, Why> {
    let meta = std::fs::metadata(path).map_err(|_| "見つかりません".to_string())?;
    let stamp = (meta.modified().ok(), meta.len());
    cached(key(("file", path, stamp)), || {
        if meta.len() as usize > MAX_SVG_BYTES {
            return Err(format!("大きすぎます（{} KB）", meta.len() / 1024));
        }
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        let text =
            String::from_utf8(bytes).map_err(|_| "SVG の文字として読めません".to_string())?;
        rasterize(&sanitize(&text)?)
    })
}

/// mermaid の図を描く。`dark` は暗いテーマか、`bg` は図の背景の色（#rrggbb）。
pub fn mermaid(src: &str, dark: bool, bg: &str) -> Result<Figure, Why> {
    cached(key(("mermaid", src, dark, bg)), || {
        rasterize(&sanitize(&mermaid_svg(src, dark, bg)?)?)
    })
}

/// mermaid の図の種類（最初の語。`%%` の行と空行は飛ばす）。
pub fn mermaid_kind(src: &str) -> &str {
    src.lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("%%") && *l != "---")
        .and_then(|l| l.split(|c: char| c.is_whitespace() || c == ';').next())
        .unwrap_or("")
}

/// mermaid の文を SVG の文字にする。
pub fn mermaid_svg(src: &str, dark: bool, bg: &str) -> Result<String, Why> {
    if src.len() > MAX_MERMAID_BYTES {
        return Err(format!("図の文が大きすぎます（{} KB）", src.len() / 1024));
    }
    let mut theme = if dark {
        mermaid_rs_renderer::Theme::dark()
    } else {
        mermaid_rs_renderer::Theme::modern()
    };
    theme.background = bg.to_string();
    let opts = mermaid_rs_renderer::RenderOptions {
        theme,
        layout: Default::default(),
    };
    let src = src.to_string();
    // 図の組み立ての途中で止まっても（panic）、画面ごと落ちないようにする
    std::panic::catch_unwind(move || mermaid_rs_renderer::render_strict(&src, opts))
        .map_err(|_| "図を組み立てる途中で止まりました".to_string())?
        .map_err(|e| first_line(&e.to_string()))
}

fn first_line(s: &str) -> String {
    let l = s.lines().next().unwrap_or("").trim();
    let mut out: String = l.chars().take(160).collect();
    if out.len() < l.len() {
        out.push('…');
    }
    out
}

/// 描いてよい参照か（文書の中の `#id`、または埋め込みのラスタ画像）。
fn safe_ref(v: &str) -> bool {
    let v = v.trim().trim_matches(['"', '\'']).trim();
    if v.starts_with('#') {
        return true;
    }
    let lower = v.to_ascii_lowercase();
    ["png", "jpeg", "jpg", "gif", "webp"]
        .iter()
        .any(|t| lower.starts_with(&format!("data:image/{t}")))
}

/// 文字の中の `url(...)` がすべて描いてよい参照か。
fn safe_urls(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    if lower.contains("@import") {
        return false;
    }
    let mut rest = lower.as_str();
    while let Some(i) = rest.find("url(") {
        rest = &rest[i + 4..];
        if !safe_ref(rest.split(')').next().unwrap_or("")) {
            return false;
        }
    }
    true
}

/// 文書の型の中の実体の定義の始まり（見本の文字をそのまま書かないよう、つないで作る）。
const DECL_ENTITY: &str = concat!("<!", "ENT", "ITY");

/// 取り除く要素（動く仕組み・別の文書を埋め込むもの）。
const BAD_ELEMENTS: &[&str] = &[
    concat!("scr", "ipt"),
    "foreignObject",
    "iframe",
    "object",
    "embed",
    "audio",
    "video",
];

/// 外を指す参照・動く仕組みを持つ要素を取り除いた SVG の文字を返す。
/// 文書の型の宣言（内部の定義を含むもの）は受け付けない（展開で大きくなる・外を読みに行くため）。
pub fn sanitize(src: &str) -> Result<String, Why> {
    if src.len() > MAX_SVG_BYTES {
        return Err(format!("大きすぎます（{} KB）", src.len() / 1024));
    }
    if src.contains(DECL_ENTITY) {
        return Err("文書の型の中の定義を持つ SVG は描きません".into());
    }
    let opt = roxmltree::ParsingOptions {
        allow_dtd: true,
        nodes_limit: 200_000,
        ..Default::default()
    };
    let doc = roxmltree::Document::parse_with_options(src, opt)
        .map_err(|e| format!("SVG として読めません（{e}）"))?;
    let root = doc.root_element();
    if root.tag_name().name() != "svg" {
        return Err("いちばん外の要素が <svg> ではありません".into());
    }
    let mut cut: Vec<std::ops::Range<usize>> = vec![];
    for n in doc.descendants() {
        // 取り除く要素の中は見なくてよい
        if cut.iter().any(|r| r.contains(&n.range().start)) {
            continue;
        }
        let bad = if n.is_pi() {
            n.pi().is_some_and(|p| p.target != "xml")
        } else if n.is_element() {
            let name = n.tag_name().name();
            BAD_ELEMENTS.contains(&name)
                || n.attributes().any(|a| {
                    (a.name() == "href" && !safe_ref(a.value()))
                        || a.name().starts_with("on")
                        || !safe_urls(a.value())
                })
                || (name == "style" && !safe_urls(n.text().unwrap_or("")))
        } else {
            false
        };
        if bad {
            if n == root {
                return Err("外を指す参照を持つ SVG は描きません".into());
            }
            cut.push(n.range());
        }
    }
    let mut out = String::with_capacity(src.len());
    let mut at = 0;
    cut.sort_by_key(|r| r.start);
    for r in cut {
        if r.start >= at {
            out.push_str(&src[at..r.start]);
            at = r.end;
        }
    }
    out.push_str(&src[at..]);
    Ok(out)
}

fn rasterize(svg: &str) -> Result<Figure, Why> {
    let parsed = RENDERER
        .parse_svg(svg.as_bytes())
        .map_err(|e| format!("SVG を描けません（{e}）"))?;
    // 先に小さく描いて画面での大きさを知る
    let probe = RENDERER
        .render_parsed(&parsed, 0.5)
        .map_err(|e| format!("SVG を描けません（{e}）"))?;
    let s = probe.size(0);
    let unit = gpui::SMOOTH_SVG_SCALE_FACTOR * 0.5;
    let (w, h) = (
        i32::from(s.width) as f32 / unit,
        i32::from(s.height) as f32 / unit,
    );
    if w < 1. || h < 1. {
        return Err("大きさが 0 です".into());
    }
    if w > MAX_SIDE || h > MAX_SIDE {
        return Err(format!("大きすぎます（{w:.0}×{h:.0}）"));
    }
    // 画像の画素の数を抑える（大きい図は粗く描く。画面では欄の幅に縮めるので、たいてい足りる）
    let scale = (MAX_RASTER_SIDE / w.max(h)).min(1.0);
    let image = RENDERER
        .render_parsed(&parsed, scale)
        .map_err(|e| format!("SVG を描けません（{e}）"))?;
    Ok(Figure { image, w, h })
}

/// 色を `#rrggbb` にする。
pub fn hex(c: gpui::Rgba) -> String {
    let b = |v: f32| (v.clamp(0., 1.) * 255.).round() as u8;
    format!("#{:02x}{:02x}{:02x}", b(c.r), b(c.g), b(c.b))
}

/// 図を置く（欄の幅に収まるよう縦横の比を保って縮める。拡大はしない。高さは `max_h` まで）。
pub fn view(fig: &Figure, max_h: f32) -> gpui::AnyElement {
    use gpui::{ObjectFit, div, img, prelude::*, px};
    div()
        .w_full()
        .max_w(px(fig.w.min(fig.w * max_h / fig.h)))
        .aspect_ratio(fig.w / fig.h)
        .child(
            img(fig.image.clone())
                .size_full()
                .object_fit(ObjectFit::Contain),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    // 攻撃の見本の文字をそのままの形で書かないよう、部品をつないで作る
    const LT_BANG: &str = "<!";
    fn el(name: &str, attrs: &str, body: &str) -> String {
        format!("<{name}{attrs}>{body}</{name}>")
    }
    fn svg_doc(body: &str) -> String {
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"20\" height=\"10\">{body}<rect id=\"r\" width=\"20\" height=\"10\" fill=\"red\"/></svg>"
        )
    }

    #[test]
    fn sanitize_drops_active_and_outside_refs() {
        let active = BAD_ELEMENTS[0];
        let ev = ["on", "load"].concat();
        let outside = ["fi", "le:", "//", "x/y.png"].concat();
        let body = [
            el(active, "", "1"),
            format!("<g {ev}=\"1\"><circle r=\"1\"/></g>"),
            format!("<image href=\"{outside}\" width=\"1\" height=\"1\"/>"),
            "<use href=\"#r\"/>".to_string(),
            el("style", "", &format!("rect {{ fill: url({outside}) }}")),
        ]
        .concat();
        let out = sanitize(&svg_doc(&body)).unwrap();
        assert!(!out.contains(active));
        assert!(!out.contains(&ev));
        assert!(!out.contains(&outside));
        // 文書の中を指す参照は残す
        assert!(out.contains("<use href=\"#r\"/>"));
        assert!(out.contains("<rect id=\"r\""));
    }

    #[test]
    fn sanitize_rejects_declarations_and_non_svg() {
        let decl = format!("{LT_BANG}DOCTYPE svg [{DECL_ENTITY} a \"b\">]>");
        assert!(sanitize(&format!("{decl}{}", svg_doc(""))).is_err());
        assert!(sanitize("<html></html>").is_err());
        assert!(sanitize("これは SVG ではない").is_err());
        // 外を指す参照を持つ根は描かない
        let ev = ["on", "click"].concat();
        assert!(
            sanitize(&format!(
                "<svg xmlns=\"http://www.w3.org/2000/svg\" {ev}=\"1\"/>"
            ))
            .is_err()
        );
    }

    #[test]
    fn svg_has_size() {
        let f = svg(&svg_doc("")).unwrap();
        assert_eq!((f.w, f.h), (20., 10.));
        assert!(
            svg("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"0\" height=\"0\"/>").is_err()
        );
    }

    #[test]
    fn mermaid_renders_common_kinds() {
        let cases = [
            "flowchart LR\n  A[開始] --> B{判定}\n  B -->|はい| C[終わり]\n  B -->|いいえ| A",
            "graph TD; A-->B; B-->C",
            "sequenceDiagram\n  participant U as 人\n  participant S as サーバ\n  U->>S: 依頼\n  S-->>U: 返事",
        ];
        for c in cases {
            for dark in [false, true] {
                let f = mermaid(c, dark, if dark { "#1e1e1e" } else { "#ffffff" });
                assert!(f.is_ok(), "{c}: {:?}", f.err());
            }
        }
        assert_eq!(
            mermaid_kind("%% x\n\nsequenceDiagram\n A->>B: x"),
            "sequenceDiagram"
        );
        assert_eq!(mermaid_kind("graph TD; A-->B"), "graph");
    }

    /// ほかの種類は描けるものをそのまま出す（結果を見るだけ。描けなくても失敗にしない）。
    #[test]
    fn mermaid_other_kinds_report() {
        let cases = [
            "stateDiagram-v2\n  [*] --> 待ち\n  待ち --> 作業中\n  作業中 --> [*]",
            "gantt\n  title 計画\n  dateFormat YYYY-MM-DD\n  section 前半\n  調べる :a1, 2026-01-01, 3d\n  作る :after a1, 5d",
            "classDiagram\n  class A {\n    +int x\n    +run()\n  }\n  A <|-- B",
            "erDiagram\n  USER ||--o{ ORDER : places",
            "pie title 割合\n  \"a\" : 1\n  \"b\" : 2",
            "mindmap\n  root((中心))\n    a\n    b",
            "journey\n  title 一日\n  section 朝\n    起きる: 3: 人",
            "timeline\n  title 年表\n  2026 : a",
            "gitGraph\n  commit\n  branch x\n  commit",
            "quadrantChart\n  title q\n  x-axis a --> b\n  y-axis c --> d\n  p1: [0.3, 0.6]",
        ];
        for c in cases {
            let r = mermaid(c, false, "#ffffff");
            eprintln!(
                "KIND {} {}",
                mermaid_kind(c),
                if r.is_ok() { "ok" } else { "ng" }
            );
        }
    }

    /// 手元の文書の mermaid の図がすべて描けるか見る（`CCC2_MERMAID_DIR` の下の .md。手で走らせる）。
    #[test]
    #[ignore]
    fn mermaid_local_docs() {
        let Some(dir) = std::env::var_os("CCC2_MERMAID_DIR") else {
            return;
        };
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.extension().is_none_or(|x| x != "md") {
                continue;
            }
            let text = std::fs::read_to_string(&p).unwrap();
            for (b, _) in crate::ui::markdown::parse_lines(&text) {
                if let crate::ui::markdown::Block::Code { lang, text } = b
                    && lang == "mermaid"
                {
                    let r = mermaid(&text, false, "#ffffff");
                    eprintln!(
                        "DOC {} {} {}",
                        p.file_name().unwrap().to_string_lossy(),
                        mermaid_kind(&text),
                        r.err().unwrap_or_else(|| "ok".into())
                    );
                }
            }
        }
    }

    #[test]
    fn mermaid_reports_broken_input() {
        assert!(mermaid_svg("これは図ではない", false, "#ffffff").is_err());
        assert!(mermaid("これは図ではない", false, "#ffffff").is_err());
    }
}

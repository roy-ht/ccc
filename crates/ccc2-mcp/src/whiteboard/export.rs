//! board_export: 窓を開かずに SVG・PNG・.drawio に書き出す。
//!
//! - 窓が開いていれば ccc2 が Excalidraw そのもので書き出す（手書きの見た目）。ここはその代わりで、
//!   線をまっすぐに描いた、形・文字・つながりが分かる図にする
//! - PNG は SVG を resvg で描く（文字は手元の字体で描く）
//! - .drawio は基本の形（四角・楕円・ひし形・文字・矢印・フレーム）だけを draw.io の形に移す。
//!   正式な構成図（AWS などのアイコン）は Agent が .drawio を直接書く（docs/ccc2-whiteboard.md 8 章）

use super::scene::{Scene, bbox, f, s};
use serde_json::Value;

const PAD: f64 = 20.0;

fn esc(t: &str) -> String {
    t.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn color(v: &str, none: &str) -> String {
    if v.is_empty() || v == "transparent" {
        none.to_string()
    } else {
        esc(v)
    }
}

/// 全体の外枠（要素が無ければ 0,0,100,100）。
fn extent(scene: &Scene) -> (f64, f64, f64, f64) {
    let mut it = scene.live().map(bbox);
    let Some(first) = it.next() else {
        return (0.0, 0.0, 100.0, 100.0);
    };
    let (mut x0, mut y0, mut x1, mut y1) = (first.0, first.1, first.0 + first.2, first.1 + first.3);
    for (x, y, w, h) in it {
        x0 = x0.min(x);
        y0 = y0.min(y);
        x1 = x1.max(x + w);
        y1 = y1.max(y + h);
    }
    (x0, y0, (x1 - x0).max(1.0), (y1 - y0).max(1.0))
}

pub fn to_svg(scene: &Scene) -> String {
    let (x0, y0, w, h) = extent(scene);
    let bg = scene.doc["appState"]["viewBackgroundColor"]
        .as_str()
        .unwrap_or("#ffffff");
    let mut out = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"{} {} {} {}\" width=\"{}\" height=\"{}\">\n",
        x0 - PAD,
        y0 - PAD,
        w + 2.0 * PAD,
        h + 2.0 * PAD,
        (w + 2.0 * PAD).round(),
        (h + 2.0 * PAD).round()
    );
    out += "<defs><marker id=\"ah\" viewBox=\"0 0 10 10\" refX=\"9\" refY=\"5\" markerWidth=\"8\" markerHeight=\"8\" orient=\"auto-start-reverse\"><path d=\"M0,0 L10,5 L0,10 z\" fill=\"context-stroke\"/></marker></defs>\n";
    out += &format!(
        "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" fill=\"{}\"/>\n",
        x0 - PAD,
        y0 - PAD,
        w + 2.0 * PAD,
        h + 2.0 * PAD,
        color(bg, "#ffffff")
    );
    // フレームを先に（中身の後ろに）
    let mut els: Vec<&Value> = scene.live().collect();
    els.sort_by_key(|e| !matches!(s(e, "type"), "frame" | "magicframe"));
    for el in els {
        out += &element_svg(el);
    }
    out += "</svg>\n";
    out
}

fn element_svg(el: &Value) -> String {
    let (x, y, w, h) = bbox(el);
    let stroke = color(s(el, "strokeColor"), "none");
    let fill = color(s(el, "backgroundColor"), "none");
    let sw = f(el, "strokeWidth").max(1.0);
    let op = el["opacity"].as_f64().unwrap_or(100.0) / 100.0;
    let dash = match s(el, "strokeStyle") {
        "dashed" => " stroke-dasharray=\"8 6\"",
        "dotted" => " stroke-dasharray=\"2 4\"",
        _ => "",
    };
    let common =
        format!("stroke=\"{stroke}\" stroke-width=\"{sw}\" fill=\"{fill}\" opacity=\"{op}\"{dash}");
    match s(el, "type") {
        "rectangle" | "embeddable" | "iframe" => {
            let r = if el["roundness"].is_null() {
                0.0
            } else {
                (w.min(h) * 0.15).min(16.0)
            };
            format!(
                "<rect x=\"{x}\" y=\"{y}\" width=\"{w}\" height=\"{h}\" rx=\"{r}\" {common}/>\n"
            )
        }
        "ellipse" => format!(
            "<ellipse cx=\"{}\" cy=\"{}\" rx=\"{}\" ry=\"{}\" {common}/>\n",
            x + w / 2.0,
            y + h / 2.0,
            w / 2.0,
            h / 2.0
        ),
        "diamond" => format!(
            "<polygon points=\"{},{} {},{} {},{} {},{}\" {common}/>\n",
            x + w / 2.0,
            y,
            x + w,
            y + h / 2.0,
            x + w / 2.0,
            y + h,
            x,
            y + h / 2.0
        ),
        "arrow" | "line" | "freedraw" => {
            let (ox, oy) = (f(el, "x"), f(el, "y"));
            let pts: Vec<String> = el["points"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|p| {
                    format!(
                        "{},{}",
                        ox + p[0].as_f64().unwrap_or(0.0),
                        oy + p[1].as_f64().unwrap_or(0.0)
                    )
                })
                .collect();
            let start = if el["startArrowhead"].is_string() {
                " marker-start=\"url(#ah)\""
            } else {
                ""
            };
            let end = if el["endArrowhead"].is_string() {
                " marker-end=\"url(#ah)\""
            } else {
                ""
            };
            format!(
                "<polyline points=\"{}\" stroke=\"{stroke}\" stroke-width=\"{sw}\" fill=\"none\" opacity=\"{op}\" stroke-linejoin=\"round\" stroke-linecap=\"round\"{dash}{start}{end}/>\n",
                pts.join(" ")
            )
        }
        "text" => {
            let fs = f(el, "fontSize").max(1.0);
            let lh = fs * el["lineHeight"].as_f64().unwrap_or(1.25);
            let (anchor, tx) = match s(el, "textAlign") {
                "center" => ("middle", x + w / 2.0),
                "right" => ("end", x + w),
                _ => ("start", x),
            };
            let mut out = format!(
                "<text x=\"{tx}\" y=\"{y}\" font-size=\"{fs}\" font-family=\"Hiragino Sans, Helvetica, sans-serif\" fill=\"{stroke}\" opacity=\"{op}\" text-anchor=\"{anchor}\">"
            );
            for (k, l) in s(el, "text").split('\n').enumerate() {
                out += &format!(
                    "<tspan x=\"{tx}\" y=\"{}\">{}</tspan>",
                    y + lh * k as f64 + fs,
                    esc(l)
                );
            }
            out += "</text>\n";
            out
        }
        "frame" | "magicframe" => format!(
            "<rect x=\"{x}\" y=\"{y}\" width=\"{w}\" height=\"{h}\" stroke=\"#bbbbbb\" stroke-width=\"1\" fill=\"none\"/>\n<text x=\"{x}\" y=\"{}\" font-size=\"14\" font-family=\"Hiragino Sans, Helvetica, sans-serif\" fill=\"#666666\">{}</text>\n",
            y - 6.0,
            esc(s(el, "name"))
        ),
        "image" => format!(
            "<rect x=\"{x}\" y=\"{y}\" width=\"{w}\" height=\"{h}\" stroke=\"#999999\" fill=\"#f1f3f5\" stroke-dasharray=\"4 4\"/>\n<text x=\"{}\" y=\"{}\" font-size=\"14\" text-anchor=\"middle\" fill=\"#868e96\" font-family=\"Hiragino Sans, sans-serif\">画像</text>\n",
            x + w / 2.0,
            y + h / 2.0
        ),
        _ => String::new(),
    }
}

/// SVG を PNG にする（`scale` 倍）。
pub fn svg_to_png(svg: &str, scale: f32) -> Result<Vec<u8>, String> {
    let mut opt = resvg::usvg::Options::default();
    opt.fontdb_mut().load_system_fonts();
    let tree =
        resvg::usvg::Tree::from_str(svg, &opt).map_err(|e| format!("SVG を読めません: {e}"))?;
    let size = tree.size();
    let (w, h) = (
        (size.width() * scale).ceil() as u32,
        (size.height() * scale).ceil() as u32,
    );
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > 64_000_000 {
        return Err(format!("書き出す大きさが扱えません（{w}x{h}）"));
    }
    let mut pm = resvg::tiny_skia::Pixmap::new(w, h).ok_or("画像を作れません")?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(scale, scale),
        &mut pm.as_mut(),
    );
    pm.encode_png()
        .map_err(|e| format!("PNG にできません: {e}"))
}

/// draw.io（diagrams.net）の形に移す（基本の形だけ）。
pub fn to_drawio(scene: &Scene, name: &str) -> String {
    let mut cells = String::new();
    let id_of = |id: &str| format!("x{}", esc(id));
    for el in scene.live() {
        let t = s(el, "type");
        let (x, y, w, h) = bbox(el);
        let stroke = color(s(el, "strokeColor"), "none");
        let fill = color(s(el, "backgroundColor"), "none");
        let text = esc(&scene.text_of(el)).replace('\n', "&#xa;");
        // 囲みの中の文字は、囲みの value に入れたので出さない
        if t == "text"
            && el["containerId"]
                .as_str()
                .is_some_and(|c| scene.get(c).is_some())
        {
            continue;
        }
        let style = match t {
            "rectangle" => format!(
                "rounded={};whiteSpace=wrap;html=1;strokeColor={stroke};fillColor={fill};",
                u8::from(!el["roundness"].is_null())
            ),
            "ellipse" => {
                format!("ellipse;whiteSpace=wrap;html=1;strokeColor={stroke};fillColor={fill};")
            }
            "diamond" => {
                format!("rhombus;whiteSpace=wrap;html=1;strokeColor={stroke};fillColor={fill};")
            }
            "text" => format!(
                "text;html=1;align=left;verticalAlign=top;whiteSpace=wrap;fontColor={stroke};fontSize={};",
                f(el, "fontSize").round()
            ),
            "frame" | "magicframe" => "swimlane;startSize=24;html=1;".to_string(),
            "arrow" | "line" => {
                let src = el["startBinding"]["elementId"]
                    .as_str()
                    .map(|v| format!(" source=\"{}\"", id_of(v)))
                    .unwrap_or_default();
                let dst = el["endBinding"]["elementId"]
                    .as_str()
                    .map(|v| format!(" target=\"{}\"", id_of(v)))
                    .unwrap_or_default();
                let end = if el["endArrowhead"].is_string() {
                    "classic"
                } else {
                    "none"
                };
                let (ox, oy) = (f(el, "x"), f(el, "y"));
                let pts = el["points"].as_array().cloned().unwrap_or_default();
                let pt = |p: Option<&Value>, k: &str| {
                    p.map(|p| {
                        format!(
                            "<mxPoint x=\"{}\" y=\"{}\" as=\"{k}\"/>",
                            ox + p[0].as_f64().unwrap_or(0.0),
                            oy + p[1].as_f64().unwrap_or(0.0)
                        )
                    })
                    .unwrap_or_default()
                };
                cells += &format!(
                    "<mxCell id=\"{}\" value=\"{text}\" style=\"endArrow={end};html=1;strokeColor={stroke};\" edge=\"1\" parent=\"1\"{src}{dst}><mxGeometry relative=\"1\" as=\"geometry\">{}{}</mxGeometry></mxCell>\n",
                    id_of(s(el, "id")),
                    pt(pts.first(), "sourcePoint"),
                    pt(pts.last(), "targetPoint"),
                );
                continue;
            }
            _ => continue,
        };
        cells += &format!(
            "<mxCell id=\"{}\" value=\"{text}\" style=\"{style}\" vertex=\"1\" parent=\"1\"><mxGeometry x=\"{x}\" y=\"{y}\" width=\"{w}\" height=\"{h}\" as=\"geometry\"/></mxCell>\n",
            id_of(s(el, "id"))
        );
    }
    format!(
        "<mxfile host=\"ccc2\">\n<diagram name=\"{}\" id=\"ccc2\">\n<mxGraphModel grid=\"1\" gridSize=\"10\"><root>\n<mxCell id=\"0\"/>\n<mxCell id=\"1\" parent=\"0\"/>\n{cells}</root></mxGraphModel>\n</diagram>\n</mxfile>\n",
        esc(name)
    )
}

//! board_read: ボードの要素を、LLM が読みやすい短い形にする（生の JSON は返さない）。
//!
//! 1 要素 1 行: `[id] 種類 v版 (x,y 幅x高さ) 「文」 つながり・グループ・フレーム・印`。
//! 位置と大きさは 10 で丸める（おおよその配置が分かれば足りる。細かい値は board_apply が計算する）。

use super::scene::{
    INSTRUCTION_COLOR, INSTRUCTION_FRAME, Scene, bbox, f, i, is_deleted, overlaps, s,
};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};

/// 読む範囲。
#[derive(Debug, Default, Clone)]
pub struct ReadOpts {
    /// この要素だけ（空なら全部）
    pub ids: Vec<String>,
    /// このフレーム（id か名前）の中だけ
    pub frame: Option<String>,
    /// 指示の印だけ
    pub instructions_only: bool,
    /// 文の最大の文字数（長い文は切る）
    pub max_text: usize,
    /// 窓で人間が今選んでいる要素（窓が開いているときだけ）
    pub selected: Vec<String>,
}

/// 指示の印（付箋・フレーム）と、その対象。
#[derive(Debug, Clone, PartialEq)]
pub struct Instruction {
    pub id: String,
    /// "付箋" か "フレーム"
    pub kind: &'static str,
    pub text: String,
    pub targets: Vec<String>,
}

pub fn type_label(t: &str) -> &str {
    match t {
        "rectangle" => "四角",
        "ellipse" => "楕円",
        "diamond" => "ひし形",
        "text" => "文字",
        "arrow" => "矢印",
        "line" => "線",
        "freedraw" => "手書き",
        "image" => "画像",
        "frame" | "magicframe" => "フレーム",
        "embeddable" | "iframe" => "埋め込み",
        other => other,
    }
}

fn r10(v: f64) -> i64 {
    ((v / 10.0).round() * 10.0) as i64
}

fn clip(t: &str, max: usize) -> String {
    let one = t.replace('\n', " / ");
    if max == 0 || one.chars().count() <= max {
        one
    } else {
        format!("{}…", one.chars().take(max).collect::<String>())
    }
}

/// 指示の付箋か（決まった色で塗った囲み）。
pub fn is_instruction_sticky(el: &Value) -> bool {
    matches!(s(el, "type"), "rectangle" | "ellipse" | "diamond")
        && s(el, "backgroundColor").eq_ignore_ascii_case(INSTRUCTION_COLOR)
}

/// 指示のフレームか（名前が「指示」で始まる）。
pub fn is_instruction_frame(el: &Value) -> bool {
    matches!(s(el, "type"), "frame" | "magicframe")
        && s(el, "name").trim_start().starts_with(INSTRUCTION_FRAME)
}

/// 本文として並べる要素（囲みに入れた文字は囲みの行にまとめるので外す）。
fn top_level(scene: &Scene) -> impl Iterator<Item = &Value> {
    scene.live().filter(|e| {
        !(s(e, "type") == "text"
            && e["containerId"]
                .as_str()
                .is_some_and(|c| scene.get(c).is_some()))
    })
}

/// 指示の印を探す。
pub fn instructions(scene: &Scene) -> Vec<Instruction> {
    let mut out = Vec::new();
    for el in top_level(scene) {
        let id = s(el, "id");
        if is_instruction_sticky(el) {
            let mut targets: Vec<String> = Vec::new();
            // 付箋から出た矢印の先
            for a in scene.live().filter(|a| s(a, "type") == "arrow") {
                if a["startBinding"]["elementId"] == id
                    && let Some(t) = a["endBinding"]["elementId"].as_str()
                {
                    targets.push(t.to_string());
                }
            }
            // 矢印が無ければ、付箋と重なっているもの
            if targets.is_empty() {
                let b = bbox(el);
                for o in top_level(scene) {
                    let oid = s(o, "id");
                    if oid != id
                        && !matches!(s(o, "type"), "arrow" | "frame" | "magicframe")
                        && !is_instruction_sticky(o)
                        && overlaps(b, bbox(o))
                    {
                        targets.push(oid.to_string());
                    }
                }
            }
            out.push(Instruction {
                id: id.into(),
                kind: "付箋",
                text: scene.text_of(el),
                targets,
            });
        } else if is_instruction_frame(el) {
            let name = s(el, "name").trim_start();
            let text = name[INSTRUCTION_FRAME.len()..]
                .trim_start_matches([':', '：', ' ', '　'])
                .to_string();
            let targets = top_level(scene)
                .filter(|o| o["frameId"] == id)
                .map(|o| s(o, "id").to_string())
                .collect();
            out.push(Instruction {
                id: id.into(),
                kind: "フレーム",
                text,
                targets,
            });
        }
    }
    out
}

/// 1 要素の行。
pub fn line(scene: &Scene, el: &Value, groups: &BTreeMap<String, usize>, max: usize) -> String {
    let t = s(el, "type");
    let mut out = format!(
        "- [{}] {} v{}",
        s(el, "id"),
        type_label(t),
        i(el, "version")
    );
    let (x, y, w, h) = bbox(el);
    out += &format!(" ({},{} {}x{})", r10(x), r10(y), r10(w), r10(h));
    let text = scene.text_of(el);
    if !text.is_empty() {
        out += &format!(" 「{}」", clip(&text, max));
    }
    if matches!(t, "arrow" | "line") {
        let a = el["startBinding"]["elementId"].as_str();
        let b = el["endBinding"]["elementId"].as_str();
        if a.is_some() || b.is_some() {
            out += &format!(" {}→{}", a.unwrap_or("?"), b.unwrap_or("?"));
        }
    }
    let bg = s(el, "backgroundColor");
    if !bg.is_empty() && bg != "transparent" {
        out += &format!(" 塗り:{bg}");
    }
    if let Some(fid) = el["frameId"].as_str() {
        out += &format!(" フレーム:{fid}");
    }
    if let Some(gs) = el["groupIds"].as_array().filter(|g| !g.is_empty()) {
        let names: Vec<String> = gs
            .iter()
            .filter_map(|g| g.as_str())
            .map(|g| format!("G{}", groups.get(g).copied().unwrap_or(0)))
            .collect();
        out += &format!(" グループ:{}", names.join(","));
    }
    if el["locked"].as_bool().unwrap_or(false) {
        out += " 固定";
    }
    if let Some(link) = el["link"].as_str() {
        out += &format!(" リンク:{link}");
    }
    if is_instruction_sticky(el) || is_instruction_frame(el) {
        out += " 【指示】";
    }
    out
}

/// board_read の本文。`busy` は窓で人間が文字を編集中・描いている途中の要素（窓が開いているときだけ Some）。
pub fn summary(scene: &Scene, opts: &ReadOpts, busy: Option<&HashSet<String>>) -> String {
    let max = if opts.max_text == 0 {
        200
    } else {
        opts.max_text
    };
    // グループに短い番号を振る（出てきた順）
    let mut groups = BTreeMap::new();
    for e in scene.live() {
        for g in e["groupIds"].as_array().into_iter().flatten() {
            if let Some(g) = g.as_str() {
                let n = groups.len() + 1;
                groups.entry(g.to_string()).or_insert(n);
            }
        }
    }
    let frame_id = opts.frame.as_ref().and_then(|fr| {
        scene
            .live()
            .find(|e| {
                matches!(s(e, "type"), "frame" | "magicframe")
                    && (s(e, "id") == fr || s(e, "name") == fr)
            })
            .map(|e| s(e, "id").to_string())
    });
    let ins = instructions(scene);
    let mut items: Vec<&Value> = top_level(scene)
        .filter(|e| opts.ids.is_empty() || opts.ids.iter().any(|x| x == s(e, "id")))
        .filter(|e| match (&opts.frame, &frame_id) {
            (None, _) => true,
            (Some(_), Some(fid)) => e["frameId"] == fid.as_str() || s(e, "id") == fid,
            (Some(_), None) => false,
        })
        .filter(|e| !opts.instructions_only || is_instruction_sticky(e) || is_instruction_frame(e))
        .collect();
    // 読む順（上から下、左から右）。フレームは中身より先に
    items.sort_by(|a, b| {
        let (ax, ay, _, _) = bbox(a);
        let (bx, by, _, _) = bbox(b);
        (r10(ay), r10(ax))
            .cmp(&(r10(by), r10(bx)))
            .then_with(|| f(a, "x").total_cmp(&f(b, "x")))
    });
    let total = top_level(scene).count();
    let deleted = scene.elements().iter().filter(|e| is_deleted(e)).count();
    let mut out = format!(
        "要素 {total} 件（消したもの {deleted} 件は省く）・版 {}\n",
        scene.revision()
    );
    if let Some(b) = busy {
        // 消えた要素（選んだまま消したもの・囲みの中の文字）は出さない
        let sel: Vec<&str> = opts
            .selected
            .iter()
            .map(String::as_str)
            .filter(|id| {
                scene.get(id).is_some_and(|e| {
                    !(s(e, "type") == "text"
                        && e["containerId"]
                            .as_str()
                            .is_some_and(|c| opts.selected.iter().any(|x| x == c)))
                })
            })
            .collect();
        if sel.is_empty() {
            out += "窓: 開いている。人間が今選んでいる要素: なし\n";
        } else {
            out += &format!(
                "窓: 開いている。人間が今選んでいる要素: {}\n",
                sel.join(", ")
            );
        }
        let mut v: Vec<&str> = b
            .iter()
            .map(String::as_str)
            .filter(|id| scene.get(id).is_some())
            .collect();
        v.sort();
        if !v.is_empty() {
            out += &format!(
                "人間が文字を編集中・描いている途中の要素（board_apply では触れない）: {}\n",
                v.join(", ")
            );
        }
    }
    if opts.frame.is_some() && frame_id.is_none() {
        out += "そのフレームはありません\n";
    }
    if items.len() < total {
        out += &format!("（{} 件を表示）\n", items.len());
    }
    for e in items {
        out += &line(scene, e, &groups, max);
        out.push('\n');
    }
    if !ins.is_empty() {
        out += &format!("\n指示（{} 件）:\n", ins.len());
        for n in &ins {
            let targets = if n.targets.is_empty() {
                "（対象なし）".to_string()
            } else {
                n.targets
                    .iter()
                    .map(|t| {
                        let tx = scene.get(t).map(|e| scene.text_of(e)).unwrap_or_default();
                        if tx.is_empty() {
                            format!("[{t}]")
                        } else {
                            format!("[{t}]「{}」", clip(&tx, 40))
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            out += &format!(
                "- [{}] {}「{}」 対象: {}\n",
                n.id,
                n.kind,
                clip(&n.text, max),
                targets
            );
        }
    }
    out
}

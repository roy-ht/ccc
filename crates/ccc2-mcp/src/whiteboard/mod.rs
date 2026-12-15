//! ホワイトボード（Excalidraw の .excalidraw）の道具: board_read・board_apply・board_export。
//! Main session と Epic Agent の両方が使う。設計は docs/ccc2-whiteboard.md。
//!
//! - ボードの場所: Epic Agent は作業ディレクトリ（worktree）の中、Main session は Project のディレクトリの中だけ
//! - 窓が開いていれば窓（ccc2）に頼み、閉じていればファイルを直接読み書きする（live.rs）

pub mod export;
pub mod live;
pub mod ops;
pub mod read;
pub mod scene;

use crate::tools::{Role, arg_str, e, opt_str, tool};
use ccc2_board::Board;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// 窓の答えを待つ長さ。
const WAIT: Duration = Duration::from_secs(15);

pub fn list(role: &Role) -> Vec<Value> {
    let s = |d: &str| json!({"type": "string", "description": d});
    let path = s(
        "ボードのファイル（.excalidraw）。Epic Agent は作業ディレクトリからの相対パス、Main session は project のディレクトリからの相対パス",
    );
    let mut common = json!({"path": path});
    if *role == Role::Main {
        common["project"] = s("ボードのある Project の名前");
    }
    let with = |extra: Value| {
        let mut p = common.clone();
        for (k, v) in extra.as_object().expect("object") {
            p[k] = v.clone();
        }
        p
    };
    let req: &[&str] = if *role == Role::Main {
        &["project", "path"]
    } else {
        &["path"]
    };
    vec![
        tool(
            "board_read",
            "ホワイトボード（.excalidraw）の要素を短い形で読む。1 行 1 要素で [id] 種類 v版 (x,y 幅x高さ)「文」・矢印のつながり（元→先）・塗り・フレーム・グループ・【指示】の印。最後に、人間が書いた指示（薄い赤 #ffc9c9 の付箋か、名前が「指示」で始まるフレーム）と、その対象を並べる。窓が開いていれば、人間が今選んでいる要素も出る。",
            with(json!({
                "ids": {"type": "array", "items": {"type": "string"}, "description": "この要素だけ読む"},
                "frame": s("このフレーム（id か名前）の中だけ読む"),
                "instructions_only": {"type": "boolean", "description": "指示の印だけ読む"},
            })),
            req,
        ),
        tool(
            "board_apply",
            "ホワイトボードに差分の操作を当てる（ファイルが無ければ作る）。窓が開いていれば画面にその場で入り（人間は ⌘Z で取り消せる・変わった所が光る）、閉じていればファイルに書く。人間が選んでいる・編集している要素（「選んで頼む」で送った要素は、文字の編集中でなければ触れる）と、version を付けて今の版と違う要素には触らない（当てなかった操作として返る）。座標は道具が計算するので、place・arrange・align の相対の指示を使う。\n\
op の形:\n\
- add: type（rectangle・ellipse・diamond・text・sticky・frame・arrow・line）, text, ref（後の操作で使う名前）, place {right_of|left_of|below|above: id か ref, gap（既定 40）, align: start|center|end}, x・y・w・h（任意）, inside（フレーム）, color（線・文字）, fill（塗り）, font_size。arrow・line は from・to（id か ref）。frame は contains（囲む要素。大きさは中身に合わせる）\n\
- update: id, version（任意）, text, color, fill, fill_style, stroke_width, stroke_style, font_size, w・h, link\n\
- move: id か ids, version（任意）, dx・dy か x・y か place\n\
- delete: id か ids, version（任意）\n\
- align: ids, edge（left・right・center・top・bottom・middle）\n\
- arrange: ids（並べる順）, direction（row: 左から右・column: 上から下）, gap, place か x・y（先頭の位置。無ければ先頭の要素の位置）\n\
- group / ungroup: ids",
            with(json!({
                "ops": {"type": "array", "items": {"type": "object"}, "description": "操作の列（上から順に当てる。1 つの操作が失敗しても、ほかは当てる）"},
            })),
            &[req, &["ops"]].concat(),
        ),
        tool(
            "board_export",
            "ホワイトボードを svg・png・drawio に書き出す。窓が開いていれば Excalidraw そのものの見た目（svg・png）で、閉じていれば線をまっすぐにした図で書き出す。drawio は基本の形（四角・楕円・ひし形・文字・矢印・フレーム）だけを移す（正式な構成図は .drawio を直接書く）。",
            with(json!({
                "format": s("svg・png・drawio（既定 svg）"),
                "out": s("書き出す先（path と同じ基準の相対パス。既定はボードと同じ場所・同じ名前で拡張子だけ変える）"),
            })),
            req,
        ),
    ]
}

/// 道具の名前が board_* なら処理する。対象外なら None。
pub fn call(
    board: &Board,
    role: &Role,
    account_dir: Option<&Path>,
    name: &str,
    args: &Value,
) -> Option<Result<String, String>> {
    if !matches!(name, "board_read" | "board_apply" | "board_export") {
        return None;
    }
    Some((|| {
        let (root, rel) = resolve(board, role, args)?;
        let path = root.join(&rel);
        let spool = account_dir.map(live::Spool::new);
        let live = spool
            .as_ref()
            .and_then(|sp| sp.presence(&path).map(|p| (sp, p)));
        match name {
            "board_read" => board_read(&path, &rel, args, live),
            "board_apply" => board_apply(&path, &rel, args, live),
            _ => board_export(&root, &path, &rel, args, live),
        }
    })())
}

/// ボードの場所（根, 根からの相対パス）。根の外・.excalidraw 以外は断る。
fn resolve(board: &Board, role: &Role, args: &Value) -> Result<(PathBuf, String), String> {
    let root = match role {
        Role::Worker { epic_id } => {
            let ep = board.get_epic(*epic_id).map_err(e)?;
            PathBuf::from(ep.workdir.clone().unwrap_or(ep.cwd))
        }
        Role::Main => {
            let p = crate::tools::find_project_pub(board, arg_str(args, "project")?)?;
            if p.host.is_some() {
                return Err(format!(
                    "「{}」はリモートの Project なので、ホワイトボードは使えません",
                    p.name
                ));
            }
            PathBuf::from(p.dir)
        }
    };
    let rel = relative(&root, arg_str(args, "path")?)?;
    if !rel.ends_with(".excalidraw") {
        return Err("path は .excalidraw のファイルです".into());
    }
    Ok((root, rel))
}

/// 根からの相対パスにする（絶対パスなら根の中だけ。.. は使えない）。
pub fn relative(root: &Path, p: &str) -> Result<String, String> {
    let p = p.trim();
    let rel = if p.starts_with('/') {
        let r = root.to_string_lossy();
        let r = r.trim_end_matches('/');
        p.strip_prefix(&format!("{r}/"))
            .ok_or_else(|| format!("{p} は {} の外です", root.display()))?
            .to_string()
    } else {
        p.trim_start_matches("./").to_string()
    };
    if rel.is_empty() || rel.split('/').any(|c| c == ".." || c.is_empty()) {
        return Err(format!(
            "path が正しくありません: {p}（.. や空の部分は使えません）"
        ));
    }
    Ok(rel)
}

fn busy_set(p: &live::Presence) -> HashSet<String> {
    p.selected.iter().cloned().collect()
}

fn board_read(
    path: &Path,
    rel: &str,
    args: &Value,
    live: Option<(&live::Spool, live::Presence)>,
) -> Result<String, String> {
    let opts = read::ReadOpts {
        ids: args["ids"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(String::from))
            .collect(),
        frame: opt_str(args, "frame").map(String::from),
        instructions_only: args["instructions_only"].as_bool().unwrap_or(false),
        max_text: 0,
        asked: Vec::new(),
    };
    let mut opts = opts;
    let (scene, busy) = match live {
        Some((sp, p)) => {
            let ans = sp.request(path, json!({"kind": "read"}), WAIT)?;
            let scene = scene::Scene::parse(ans["scene"].as_str().unwrap_or(""))?;
            let busy: HashSet<String> = ans["busy"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_else(|| busy_set(&p));
            opts.asked = ans["asked"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|x| x.as_str().map(String::from))
                .collect();
            (scene, Some(busy))
        }
        None => {
            if !path.exists() {
                return Err(format!(
                    "{rel} がありません（board_apply で要素を足すと作ります）"
                ));
            }
            (scene::Scene::load(path)?, None)
        }
    };
    Ok(format!(
        "ボード {rel}\n{}",
        read::summary(&scene, &opts, busy.as_ref())
    ))
}

fn board_apply(
    path: &Path,
    rel: &str,
    args: &Value,
    live: Option<(&live::Spool, live::Presence)>,
) -> Result<String, String> {
    let ops = args["ops"]
        .as_array()
        .ok_or("ops（操作の配列）が要ります")?;
    if ops.is_empty() {
        return Err("ops が空です".into());
    }
    if let Some((sp, _)) = live {
        let ans = sp.request(path, json!({"kind": "apply", "ops": ops}), WAIT)?;
        return if ans["ok"].as_bool().unwrap_or(false) {
            Ok(format!(
                "ボード {rel}（窓に入れました。人間は ⌘Z で取り消せます）\n{}",
                ans["text"].as_str().unwrap_or("")
            ))
        } else {
            Err(ans["text"]
                .as_str()
                .unwrap_or("窓で当てられませんでした")
                .to_string())
        };
    }
    let (sc, created) = if path.exists() {
        (scene::Scene::load(path)?, false)
    } else {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d).map_err(|e| format!("{} を作れません: {e}", d.display()))?;
        }
        (scene::Scene::empty(), true)
    };
    let applied = ops::apply(&sc, ops, &HashSet::new())?;
    if applied.upsert.is_empty() && applied.deleted.is_empty() {
        return Err(format!("何も当てませんでした\n{}", applied.report()));
    }
    applied.scene.save(path)?;
    Ok(format!(
        "ボード {rel}（{}。窓は閉じているのでファイルに書きました）\n{}",
        if created {
            "新しく作りました"
        } else {
            "書き換えました"
        },
        applied.report()
    ))
}

fn board_export(
    root: &Path,
    path: &Path,
    rel: &str,
    args: &Value,
    live: Option<(&live::Spool, live::Presence)>,
) -> Result<String, String> {
    let format = opt_str(args, "format").unwrap_or("svg");
    if !matches!(format, "svg" | "png" | "drawio") {
        return Err(format!("format は svg・png・drawio です（{format}）"));
    }
    let out_rel = match opt_str(args, "out") {
        Some(o) => relative(root, o)?,
        None => format!("{}.{format}", rel.trim_end_matches(".excalidraw")),
    };
    let out = root.join(&out_rel);
    let bytes: Vec<u8>;
    let mut how = "線をまっすぐにした図";
    match (live, format) {
        (Some((sp, _)), "svg" | "png") => {
            let ans = sp.request(path, json!({"kind": "export", "format": format}), WAIT)?;
            if let Some(err) = ans["error"].as_str() {
                return Err(format!("窓で書き出せませんでした: {err}"));
            }
            let data = ans["data"].as_str().ok_or("窓の答えに data がありません")?;
            bytes = if format == "png" {
                base64_decode(data)?
            } else {
                data.as_bytes().to_vec()
            };
            how = "Excalidraw の見た目";
        }
        (live, _) => {
            let sc = match live {
                Some((sp, _)) => {
                    let ans = sp.request(path, json!({"kind": "read"}), WAIT)?;
                    scene::Scene::parse(ans["scene"].as_str().unwrap_or(""))?
                }
                None => scene::Scene::load(path)?,
            };
            bytes = match format {
                "svg" => export::to_svg(&sc).into_bytes(),
                "png" => export::svg_to_png(&export::to_svg(&sc), 2.0)?,
                _ => {
                    let name = Path::new(rel)
                        .file_stem()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_default();
                    how = "基本の形だけ";
                    export::to_drawio(&sc, &name).into_bytes()
                }
            };
        }
    }
    if let Some(d) = out.parent() {
        std::fs::create_dir_all(d).map_err(|e| format!("{} を作れません: {e}", d.display()))?;
    }
    scene::write_atomic(&out, &bytes)?;
    Ok(format!(
        "{rel} を {out_rel} に書き出しました（{format}・{how}・{} バイト）",
        bytes.len()
    ))
}

/// base64 を戻す（窓が返す PNG）。
pub fn base64_decode(s: &str) -> Result<Vec<u8>, String> {
    let val = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        } as u32)
    };
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut buf, mut bits) = (0u32, 0u32);
    for c in s.bytes().filter(|c| !c.is_ascii_whitespace() && *c != b'=') {
        let v = val(c).ok_or("base64 として読めません")?;
        buf = (buf << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1 << bits) - 1;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests;

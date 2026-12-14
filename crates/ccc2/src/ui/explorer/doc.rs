//! Explorer の、画面と関係ない処理（パスの扱い・リンク先の解決・Markdown の組み立て・フォルダの一覧・引用の文）。

use super::*;

/// 根からの相対パス（根そのものなら "."、根の外なら絶対パス）。
pub(super) fn rel_path(root: &Path, p: &Path) -> String {
    match p.strip_prefix(root) {
        Ok(r) if r.as_os_str().is_empty() => ".".into(),
        Ok(r) => r.display().to_string(),
        Err(_) => p.display().to_string(),
    }
}

/// `..` と `.` を取り除く（ファイルが無くても使える）。
fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            c => out.push(c.as_os_str()),
        }
    }
    out
}

/// %20 などを戻す（リンクの中のファイル名）。
pub(super) fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && b[i + 1].is_ascii_hexdigit()
            && b[i + 2].is_ascii_hexdigit()
            && let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

/// 文書の中のリンク・画像の場所を、根の中のパスにする（`/` で始まれば根から、ほかは文書から）。
/// 根の外なら None。
pub(super) fn resolve_local(root: &Path, doc: &Path, link: &str) -> Option<PathBuf> {
    let link = decode(link);
    let p = if let Some(r) = link.strip_prefix('/') {
        root.join(r)
    } else {
        doc.parent().unwrap_or(root).join(&link)
    };
    let p = normalize(&p);
    p.starts_with(root).then_some(p)
}

/// プレビューのまとまりを作る（画像だけの段落は画像に、mermaid のコードブロックと直接書いた
/// `<svg>` は図にする）。
/// `image` は、根の中の画像のパスを、表示に使うファイルにする（無ければ None）。
pub(super) fn build_doc(
    src: &str,
    path: &Path,
    root: &Path,
    image: &dyn Fn(&Path) -> Option<PathBuf>,
) -> Vec<(DocItem, Range<usize>)> {
    let lines: Vec<&str> = src.lines().collect();
    let mut out = vec![];
    // 頭の frontmatter は 1 つのまとまりにし、その行は空にしてから解析する（行の番号は変えない）
    let blocks = match markdown::frontmatter(src) {
        Some((items, n)) => {
            out.push((DocItem::Frontmatter(items), 0..n));
            let rest: Vec<&str> = (0..n)
                .map(|_| "")
                .chain(lines[n..].iter().copied())
                .collect();
            markdown::parse_lines_html(&rest.join("\n"))
        }
        None => markdown::parse_lines_html(src),
    };
    let closes = |r: &Range<usize>| {
        lines
            .get(r.clone())
            .unwrap_or_default()
            .iter()
            .any(|l| l.contains("</svg>"))
    };
    let mut i = 0;
    while i < blocks.len() {
        let (b, r) = &blocks[i];
        i += 1;
        // 直接書いた <svg>：</svg> のある行までのまとまりを 1 つにする（閉じていなければふつうに出す）
        if matches!(b, Block::Para(_))
            && lines
                .get(r.start)
                .is_some_and(|l| l.trim_start().starts_with("<svg"))
            && let Some(last) = (i - 1..blocks.len()).find(|&j| closes(&blocks[j].1))
        {
            let range = r.start..blocks[last].1.end;
            out.push((DocItem::Svg(lines[range.clone()].join("\n")), range));
            i = last + 1;
            continue;
        }
        out.push((
            item(
                b.clone(),
                lines.get(r.clone()).unwrap_or_default(),
                path,
                root,
                image,
            ),
            r.clone(),
        ));
    }
    out
}

/// 1 つのまとまり（`src` はその元の文字の行）。
fn item(
    b: Block,
    src: &[&str],
    path: &Path,
    root: &Path,
    image: &dyn Fn(&Path) -> Option<PathBuf>,
) -> DocItem {
    if let Block::Code { lang, .. } = &b
        && lang.eq_ignore_ascii_case("mermaid")
    {
        return DocItem::Mermaid(b);
    }
    if matches!(b, Block::Para(_))
        && let Some(imgs) = src
            .iter()
            .map(|l| markdown::images_only(l))
            .collect::<Option<Vec<_>>>()
        && imgs.iter().any(|l| !l.is_empty())
    {
        let items = imgs
            .into_iter()
            .flatten()
            .map(|(alt, url)| {
                let src = if url.starts_with("http://") || url.starts_with("https://") {
                    ImgSrc::Remote(url)
                } else {
                    match resolve_local(root, path, &url).and_then(|p| image(&p)) {
                        Some(p) => ImgSrc::Local(p),
                        None => ImgSrc::Missing(url),
                    }
                };
                (alt, src)
            })
            .collect();
        return DocItem::Images(items);
    }
    DocItem::Block(b)
}

/// コミットの中の画像を、表示に使うファイルにする（`cache` に blob の id の名前で書き出す）。
/// 根の外・木に無いもの・ファイルでないもの・LFS のポインタ・大きすぎるものは None。
pub(super) fn snap_image(s: &Snapshot, root: &Path, p: &Path, cache: &Path) -> Option<PathBuf> {
    let n = s.node(&s.rel_of(root, p)?)?;
    let ext = p.extension()?.to_string_lossy().to_ascii_lowercase();
    if n.kind != Kind::File {
        return None;
    }
    s.image_file(&n, &ext, cache, crate::ui::image_view::MAX_BYTES)
        .ok()
}

/// コードブロックの言語名（引用の ``` の後ろに付ける）。
pub(super) fn fence_lang(lang: Lang) -> &'static str {
    match lang {
        Lang::Rust => "rust",
        Lang::Python => "python",
        Lang::Js => "ts",
        Lang::Shell => "sh",
        Lang::Toml => "toml",
        Lang::Yaml => "yaml",
        Lang::Json => "json",
        Lang::Markdown => "markdown",
        Lang::CLike | Lang::Plain => "",
    }
}

/// 引用の文（パス・行の範囲・選んだ文字）。人間が続けて依頼の文を書けるよう、最後は空行にする。
///
/// ```text
/// 引用（crates/a.rs:12-20）:
/// ```rust
/// 選んだ文字
/// ```
/// ```
pub fn quote_text(path: &str, lines: Option<(usize, usize)>, text: &str, lang: &str) -> String {
    let at = match lines {
        Some((a, b)) if a == b => format!("{path}:{a}"),
        Some((a, b)) => format!("{path}:{a}-{b}"),
        None => path.to_string(),
    };
    // 本文に ``` があっても閉じないよう、それより長い ` で囲む
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    let body = text.trim_end_matches('\n');
    format!("引用（{at}）:\n{fence}{lang}\n{body}\n{fence}\n\n")
}

pub(super) fn walk(dir: &Path, depth: usize, expanded: &[PathBuf], out: &mut Vec<Entry>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut items: Vec<(PathBuf, bool)> = rd
        .flatten()
        .filter(|e| !HIDDEN.contains(&e.file_name().to_string_lossy().as_ref()))
        .map(|e| {
            let p = e.path();
            let d = p.is_dir();
            (p, d)
        })
        .collect();
    items.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| a.0.file_name().cmp(&b.0.file_name()))
    });
    for (p, d) in items.into_iter().take(2000) {
        let open = d && expanded.contains(&p);
        out.push(Entry {
            path: p.clone(),
            depth,
            dir: d,
            mark: None,
        });
        if open {
            walk(&p, depth + 1, expanded, out);
        }
    }
}

/// コミットの木から、`dir`（根の中のパス）の下の一覧を作る（並び・隠すもの・上限は `walk` と同じ）。
pub(super) fn git_walk(
    s: &Snapshot,
    root: &Path,
    dir: &Path,
    depth: usize,
    expanded: &[PathBuf],
    out: &mut Vec<Entry>,
) {
    let Some(rel) = s.rel_of(root, dir) else {
        return;
    };
    let mut items: Vec<(String, Kind)> = s
        .children(&rel)
        .into_iter()
        .filter(|(n, _)| !HIDDEN.contains(&n.as_str()))
        .collect();
    items.sort_by(|a, b| {
        (b.1 == Kind::Dir)
            .cmp(&(a.1 == Kind::Dir))
            .then_with(|| a.0.cmp(&b.0))
    });
    for (name, kind) in items.into_iter().take(2000) {
        let p = dir.join(&name);
        let d = kind == Kind::Dir;
        let open = d && expanded.contains(&p);
        out.push(Entry {
            path: p.clone(),
            depth,
            dir: d,
            mark: match kind {
                Kind::Symlink => Some("symlink"),
                Kind::Submodule => Some("submodule"),
                _ => None,
            },
        });
        if open {
            git_walk(s, root, &p, depth + 1, expanded, out);
        }
    }
}

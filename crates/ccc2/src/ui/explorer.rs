//! Explorer: エージェントの成果物を確かめるための、別ウィンドウのファイル閲覧。
//!
//! - 左にフォルダの一覧（右クリックでパスのコピー・Finder で表示・Epic Agent に話すなど）
//! - 右に選んだファイルの中身（テキストは先頭 2,000 行まで。コードは色分けする）。画像はそのまま表示する
//! - Markdown は「プレビュー」と「元の文字」を切り替えて見る（既定はプレビュー）
//! - 中身の文字はマウスで選んで ⌘C でコピーでき、選んだ範囲をパス・行の範囲付きで Epic Agent
//!   （または Main session）への入力欄に引用できる

use super::highlight::{self, Lang, Spans};
use super::markdown::{self, Align, Block, Rich};
use super::selectable::{CopySelection, Key, Pos, SelectAllText, Selection};
use super::{short_path, theme, workspace};
use gpui::{
    AnyElement, App, Bounds, ClipboardItem, Context, CursorStyle, FocusHandle, FontWeight,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, Pixels, Point,
    ScrollHandle, SharedString, Window, WindowBounds, WindowOptions, div, img, prelude::*, px, rgb,
    size,
};
use std::ops::Range;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

const MAX_PREVIEW_BYTES: u64 = 2 * 1024 * 1024;
const MAX_LINES: usize = 2000;
const HIDDEN: &[&str] = &[".git", "target", "node_modules", ".DS_Store"];
const IMAGE_EXT: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "ico", "tiff",
];

/// 既定のアプリで開くと、プログラムとして動いてしまうもの（Finder で場所を示すだけにする）。
const RUNNABLE: &[&str] = &[
    "app",
    "command",
    "tool",
    "terminal",
    "pkg",
    "mpkg",
    "dmg",
    "workflow",
    "action",
    "scpt",
    "scptd",
    "applescript",
    "jar",
    "sh",
    "zsh",
    "bash",
    "py",
    "rb",
    "pl",
    "webloc",
    "inetloc",
    "fileloc",
    "url",
    "prefpane",
    "mobileconfig",
];

/// 既定のアプリで開くと動いてしまうもの（フォルダ・実行できるファイル・アプリなど）。
pub(crate) fn runnable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    if p.is_dir() {
        return true;
    }
    let exec = std::fs::metadata(p).is_ok_and(|m| m.permissions().mode() & 0o111 != 0);
    let ext = p
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    exec || RUNNABLE.contains(&ext.as_str())
}

/// Explorer で見ているものの持ち主（引用・右クリックの「話す」の送り先を決める）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Owner {
    /// アカウントの id（そのアカウントのウィンドウの入力欄へ入れる）
    pub account: String,
    /// 根が Epic の worktree（作業ディレクトリ）なら、その Epic
    pub epic: Option<i64>,
}

/// 引用して話す先。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dest {
    /// その Epic の Epic Agent（既定）
    Epic(i64),
    Main,
}

pub fn open(root: String, color: u32, owner: Option<Owner>, cx: &mut App) {
    open_at(root, None, color, owner, cx)
}

/// `file` を選んだ状態で開く（`root` の中なら、そこまでのフォルダを開いておく）。
pub fn open_at(
    root: String,
    file: Option<PathBuf>,
    color: u32,
    owner: Option<Owner>,
    cx: &mut App,
) {
    let bounds = Bounds::centered(None, size(px(1100.), px(760.)), cx);
    let _ = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some(format!("Explorer — {}", short_path(&root)).into()),
                ..Default::default()
            }),
            ..Default::default()
        },
        |_, cx| {
            cx.new(|cx| {
                let mut e = Explorer::new(PathBuf::from(root), color, owner, cx);
                if let Some(f) = file {
                    e.select(f);
                }
                e
            })
        },
    );
}

struct Entry {
    path: PathBuf,
    depth: usize,
    dir: bool,
}

/// 中身の表示。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Source,
    Preview,
}

enum Content {
    Empty,
    Text {
        lines: Vec<String>,
        spans: Vec<Spans>,
        lang: Lang,
    },
    Image(PathBuf),
}

/// プレビューの画像の場所。
#[derive(Debug, Clone, PartialEq, Eq)]
enum ImgSrc {
    /// 文書からの相対パス・根からのパスで見つかった、根の中の画像
    Local(PathBuf),
    /// 外部の URL（取りに行かない。押すとブラウザで開く）
    Remote(String),
    /// 見つからない・根の外
    Missing(String),
}

/// プレビューのまとまり。
enum DocItem {
    Block(Block),
    /// 画像だけの段落（代わりの文字と場所）
    Images(Vec<(String, ImgSrc)>),
}

enum MenuKind {
    Entry(PathBuf, bool),
    Content,
}

pub struct Explorer {
    root: PathBuf,
    color: u32,
    owner: Option<Owner>,
    expanded: Vec<PathBuf>,
    entries: Vec<Entry>,
    selected: Option<PathBuf>,
    content: Content,
    /// Markdown のプレビュー（まとまりと、元の文字の行の範囲）
    doc: Vec<(DocItem, Range<usize>)>,
    mode: Mode,
    note: Option<String>,
    sel: Selection,
    focus: FocusHandle,
    scroll: ScrollHandle,
    menu: Option<(MenuKind, Point<Pixels>)>,
    flash: Option<(Instant, String)>,
    /// リンクで移る前に見ていたファイル（「← 戻る」）
    back: Vec<PathBuf>,
    /// 読み込んだ後に移る見出し（`a.md#見出し`）
    pending_anchor: Option<String>,
}

impl Explorer {
    fn new(root: PathBuf, color: u32, owner: Option<Owner>, cx: &mut Context<Self>) -> Self {
        let mut e = Explorer {
            expanded: vec![root.clone()],
            root,
            color,
            owner,
            entries: vec![],
            selected: None,
            content: Content::Empty,
            doc: vec![],
            mode: Mode::Preview,
            note: None,
            sel: Selection::default(),
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            menu: None,
            flash: None,
            back: vec![],
            pending_anchor: None,
        };
        e.rebuild();
        e
    }

    /// ファイルを選び、そこまでのフォルダを開く。
    fn select(&mut self, file: PathBuf) {
        for a in file.ancestors().skip(1) {
            if !a.starts_with(&self.root) {
                break;
            }
            if !self.expanded.iter().any(|p| p == a) {
                self.expanded.push(a.to_path_buf());
            }
        }
        self.rebuild();
        self.load(&file);
        self.selected = Some(file);
    }

    fn rebuild(&mut self) {
        let mut out = Vec::new();
        walk(&self.root, 0, &self.expanded, &mut out);
        self.entries = out;
    }

    fn click(&mut self, path: PathBuf, dir: bool, cx: &mut Context<Self>) {
        self.menu = None;
        if dir {
            if let Some(i) = self.expanded.iter().position(|p| p == &path) {
                self.expanded.remove(i);
            } else {
                self.expanded.push(path);
            }
            self.rebuild();
        } else {
            self.load(&path);
            self.selected = Some(path);
        }
        cx.notify();
    }

    fn load(&mut self, path: &Path) {
        self.content = Content::Empty;
        self.doc.clear();
        self.note = None;
        self.sel.clear();
        self.scroll.set_offset(gpui::point(px(0.), px(0.)));
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        if IMAGE_EXT.contains(&ext.as_str()) && path.is_file() {
            self.content = Content::Image(path.to_path_buf());
            return;
        }
        match std::fs::metadata(path) {
            Ok(m) if m.len() > MAX_PREVIEW_BYTES => {
                self.note = Some(format!(
                    "大きすぎるため表示しません（{} KB）",
                    m.len() / 1024
                ))
            }
            Ok(_) => match std::fs::read(path) {
                Ok(bytes) => match String::from_utf8(bytes) {
                    Ok(s) => self.set_text(path, s),
                    Err(_) => self.note = Some("テキストではないため表示しません".into()),
                },
                Err(e) => self.note = Some(e.to_string()),
            },
            Err(e) => self.note = Some(e.to_string()),
        }
    }

    fn set_text(&mut self, path: &Path, s: String) {
        let total = s.lines().count();
        let lines: Vec<String> = s
            .lines()
            .take(MAX_LINES)
            .map(|l| l.replace('\t', "    "))
            .collect();
        if total > MAX_LINES {
            self.note = Some(format!(
                "先頭 {MAX_LINES} 行を表示しています（全 {total} 行）"
            ));
        }
        let lang = Lang::for_path(path);
        let spans = highlight::highlight(lang, &lines);
        if lang.is_markdown() {
            self.doc = build_doc(&s, path, &self.root);
        }
        self.content = Content::Text { lines, spans, lang };
    }

    fn is_markdown(&self) -> bool {
        matches!(self.content, Content::Text { lang, .. } if lang.is_markdown())
    }

    /// 今の表示（Markdown 以外は元の文字だけ）。
    fn shown_mode(&self) -> Mode {
        if self.is_markdown() {
            self.mode
        } else {
            Mode::Source
        }
    }

    fn set_mode(&mut self, m: Mode, cx: &mut Context<Self>) {
        if self.mode != m {
            self.mode = m;
            self.sel.clear();
            self.scroll.set_offset(gpui::point(px(0.), px(0.)));
        }
        cx.notify();
    }

    fn flash(&mut self, s: impl Into<String>) {
        self.flash = Some((Instant::now(), s.into()));
    }

    /// 根からの相対パス（根そのものなら "."）。
    fn rel(&self, p: &Path) -> String {
        rel_path(&self.root, p)
    }

    // ---- リンク ------------------------------------------------------------

    /// プレビューのリンクを押したとき。
    fn follow(&mut self, url: &str, cx: &mut Context<Self>) {
        self.menu = None;
        if url.starts_with("http://") || url.starts_with("https://") {
            if ccc2_board::valid_review_url(url) {
                match std::process::Command::new("open").arg(url).spawn() {
                    Ok(_) => self.flash("ブラウザで開きました"),
                    Err(e) => self.flash(format!("開けませんでした: {e}")),
                }
            } else {
                self.flash("開けない URL です");
            }
            cx.notify();
            return;
        }
        if let Some(anchor) = url.strip_prefix('#') {
            if !self.scroll_to_anchor(anchor) {
                self.flash(format!("見出しが見つかりません: #{anchor}"));
            }
            cx.notify();
            return;
        }
        if url.contains(':') && !url.starts_with('/') {
            // mailto: など
            self.flash(format!("開けないリンクです: {url}"));
            cx.notify();
            return;
        }
        let (path, anchor) = match url.split_once('#') {
            Some((p, a)) => (p, Some(a.to_string())),
            None => (url, None),
        };
        let Some(cur) = self.selected.clone() else {
            return;
        };
        match resolve_local(&self.root, &cur, path) {
            Some(target) if target.is_dir() => {
                if !self.expanded.contains(&target) {
                    self.expanded.push(target.clone());
                }
                self.select_dir(target);
            }
            Some(target) if target.exists() => {
                self.back.push(cur);
                self.select(target);
                if let Some(a) = anchor {
                    self.pending_anchor = Some(a);
                }
            }
            Some(target) => self.flash(format!("見つかりません: {}", self.rel(&target))),
            None => self.flash(format!("Explorer の根の外は開きません: {path}")),
        }
        cx.notify();
    }

    fn select_dir(&mut self, dir: PathBuf) {
        for a in dir.ancestors() {
            if !a.starts_with(&self.root) {
                break;
            }
            if !self.expanded.iter().any(|p| p == a) {
                self.expanded.push(a.to_path_buf());
            }
        }
        self.rebuild();
    }

    /// 見出しへ移る（プレビューで見ているとき）。見つかれば true。
    fn scroll_to_anchor(&mut self, anchor: &str) -> bool {
        let want = decode(anchor).to_lowercase();
        let mut seen: std::collections::HashMap<String, usize> = Default::default();
        for (i, (item, _)) in self.doc.iter().enumerate() {
            if let DocItem::Block(Block::Heading(_, r)) = item {
                // 同じ見出しが続くときは -1, -2 を付ける（GitHub と同じ）
                let base = markdown::slug(&r.text);
                let n = seen.entry(base.clone()).or_insert(0);
                let s = if *n == 0 {
                    base.clone()
                } else {
                    format!("{base}-{n}")
                };
                *n += 1;
                if s == want {
                    self.mode = Mode::Preview;
                    self.scroll.scroll_to_top_of_item(i);
                    return true;
                }
            }
        }
        false
    }

    fn go_back(&mut self, cx: &mut Context<Self>) {
        if let Some(p) = self.back.pop() {
            self.select(p);
        }
        cx.notify();
    }

    // ---- コピー・引用 ------------------------------------------------------------

    fn copy_selection(&mut self, cx: &mut Context<Self>) {
        if let Some(t) = self.sel.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(t));
            self.flash("コピーしました");
        }
        self.menu = None;
        cx.notify();
    }

    fn copy(&mut self, text: String, what: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.flash(format!("{what}をコピーしました"));
        self.menu = None;
        cx.notify();
    }

    /// 選んでいる範囲の、元の文字の行（1 始まり・両端を含む）。
    fn selected_lines(&self) -> Option<(usize, usize)> {
        let (a, b) = self.sel.selected_keys()?;
        match self.shown_mode() {
            Mode::Source => Some((a.0 as usize + 1, b.0 as usize + 1)),
            Mode::Preview => {
                let ra = &self.doc.get(a.0 as usize)?.1;
                let rb = &self.doc.get(b.0 as usize)?.1;
                Some((ra.start + 1, rb.end.max(rb.start + 1)))
            }
        }
    }

    /// 送り先の既定（見ている根が Epic の worktree ならその Epic Agent、でなければ Main session）。
    fn default_dest(&self) -> Option<Dest> {
        let o = self.owner.as_ref()?;
        Some(o.epic.map_or(Dest::Main, Dest::Epic))
    }

    /// 送り先に見せるパス（Epic Agent には作業ディレクトリからの相対パス、Main session には絶対パス）。
    fn path_for(&self, dest: Dest, p: &Path) -> String {
        match dest {
            Dest::Epic(_) => self.rel(p),
            Dest::Main => p.display().to_string(),
        }
    }

    /// 選んだ範囲を引用して、送り先の入力欄に入れる。
    fn quote_selection(&mut self, dest: Dest, cx: &mut Context<Self>) {
        self.menu = None;
        let (Some(file), Some(text)) = (self.selected.clone(), self.sel.selected_text()) else {
            self.flash("引用する文字を選んでください");
            cx.notify();
            return;
        };
        let lang = match &self.content {
            Content::Text { lang, .. } if self.shown_mode() == Mode::Source => fence_lang(*lang),
            _ => "",
        };
        let q = quote_text(
            &self.path_for(dest, &file),
            self.selected_lines(),
            &text,
            lang,
        );
        self.send_to(dest, q, cx);
    }

    /// ファイル・フォルダのパスを入れて話す（右クリックのメニュー）。
    fn talk_about(&mut self, dest: Dest, p: &Path, cx: &mut Context<Self>) {
        self.menu = None;
        let q = format!("`{}` について: ", self.path_for(dest, p));
        self.send_to(dest, q, cx);
    }

    fn send_to(&mut self, dest: Dest, text: String, cx: &mut Context<Self>) {
        let Some(owner) = self.owner.clone() else {
            self.flash("送り先のアカウントが分かりません");
            cx.notify();
            return;
        };
        let w = cx
            .global::<workspace::Workspace>()
            .open
            .get(&owner.account)
            .and_then(|o| o.window);
        let Some(w) = w else {
            self.flash("アカウントのウィンドウが閉じています。開いてからもう一度試してください");
            cx.notify();
            return;
        };
        let ok = w
            .update(cx, |app, window, cx| {
                app.receive_quote(dest, &text, window, cx);
                window.activate_window();
            })
            .is_ok();
        self.flash(if ok {
            "入力欄に入れました。依頼の文を書き足して送ってください"
        } else {
            "入力欄に入れられませんでした"
        });
        cx.notify();
    }

    /// 既定のアプリで開く（動いてしまうものは Finder で示すだけ）。
    fn open_with_app(&mut self, p: &Path, reveal: bool, cx: &mut Context<Self>) {
        self.menu = None;
        let reveal = reveal || runnable(p);
        let mut c = std::process::Command::new("open");
        if reveal {
            c.arg("-R");
        }
        match c.arg(p).spawn() {
            Ok(_) if reveal => self.flash("Finder で場所を示しました"),
            Ok(_) => self.flash("開きました"),
            Err(e) => self.flash(format!("開けませんでした: {e}")),
        }
        cx.notify();
    }

    // ---- 開発用の命令 ------------------------------------------------------------

    /// 画面確認用の命令（main.rs の `xp …`）。
    pub fn dev_command(&mut self, line: &str, cx: &mut Context<Self>) {
        let (a, rest) = line.split_once(' ').unwrap_or((line, ""));
        let rest = rest.trim();
        match a {
            // select <根からの相対パス>
            "select" => {
                self.menu = None;
                let p = self.root.join(rest);
                self.select(p);
            }
            "mode" => {
                let m = if rest == "source" {
                    Mode::Source
                } else {
                    Mode::Preview
                };
                self.set_mode(m, cx);
            }
            // lines 3 5: 中身の 3〜5 番目のまとまり（元の文字なら行）を選ぶ
            "lines" => {
                let v: Vec<i64> = rest
                    .split_whitespace()
                    .filter_map(|x| x.parse().ok())
                    .collect();
                if let [s, e] = v[..] {
                    self.sel.set_range(
                        Pos {
                            key: (s - 1, 0),
                            idx: 0,
                        },
                        Pos {
                            key: (e - 1, u32::MAX),
                            idx: usize::MAX,
                        },
                    );
                }
            }
            "menu-entry" => {
                let p = self.root.join(rest);
                let dir = p.is_dir();
                self.menu = Some((MenuKind::Entry(p, dir), gpui::point(px(120.), px(140.))));
            }
            "menu-content" => {
                self.menu = Some((MenuKind::Content, gpui::point(px(520.), px(200.))));
            }
            "link" => self.follow(rest, cx),
            "quote" => {
                let d = if rest == "main" {
                    Some(Dest::Main)
                } else {
                    self.default_dest()
                };
                if let Some(d) = d {
                    self.quote_selection(d, cx);
                }
            }
            "copy" => {
                eprintln!("ccc2: xp copy: {:?}", self.sel.selected_text());
            }
            _ => eprintln!("ccc2: unknown explorer command: {line}"),
        }
        cx.notify();
    }
}

/// 根からの相対パス（根そのものなら "."、根の外なら絶対パス）。
fn rel_path(root: &Path, p: &Path) -> String {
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
fn decode(s: &str) -> String {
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
fn resolve_local(root: &Path, doc: &Path, link: &str) -> Option<PathBuf> {
    let link = decode(link);
    let p = if let Some(r) = link.strip_prefix('/') {
        root.join(r)
    } else {
        doc.parent().unwrap_or(root).join(&link)
    };
    let p = normalize(&p);
    p.starts_with(root).then_some(p)
}

/// プレビューのまとまりを作る（画像だけの段落は画像にする）。
fn build_doc(src: &str, path: &Path, root: &Path) -> Vec<(DocItem, Range<usize>)> {
    let lines: Vec<&str> = src.lines().collect();
    markdown::parse_lines(src)
        .into_iter()
        .map(|(b, r)| {
            if matches!(b, Block::Para(_)) {
                let imgs: Option<Vec<(String, String)>> = lines
                    .get(r.clone())
                    .unwrap_or_default()
                    .iter()
                    .map(|l| markdown::images_only(l))
                    .collect::<Option<Vec<_>>>()
                    .map(|v| v.into_iter().flatten().collect());
                if let Some(imgs) = imgs {
                    let items = imgs
                        .into_iter()
                        .map(|(alt, url)| {
                            let src = if url.starts_with("http://") || url.starts_with("https://") {
                                ImgSrc::Remote(url)
                            } else {
                                match resolve_local(root, path, &url) {
                                    Some(p) if p.is_file() => ImgSrc::Local(p),
                                    _ => ImgSrc::Missing(url),
                                }
                            };
                            (alt, src)
                        })
                        .collect();
                    return (DocItem::Images(items), r);
                }
            }
            (DocItem::Block(b), r)
        })
        .collect()
}

/// コードブロックの言語名（引用の ``` の後ろに付ける）。
fn fence_lang(lang: Lang) -> &'static str {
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

fn walk(dir: &Path, depth: usize, expanded: &[PathBuf], out: &mut Vec<Entry>) {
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
        });
        if open {
            walk(&p, depth + 1, expanded, out);
        }
    }
}

// ---- 描画 ------------------------------------------------------------

fn small_button(id: &str, label: &str, active: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(SharedString::from(id.to_string()))
        .px_2()
        .py(px(3.))
        .rounded_md()
        .text_xs()
        .border_1()
        .border_color(if active {
            theme::accent()
        } else {
            theme::border()
        })
        .when(active, |d| d.bg(theme::card_selected()))
        .cursor_pointer()
        .hover(|d| d.bg(theme::card_hover()))
        .child(label.to_string())
}

impl Explorer {
    fn tree(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        self.entries
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let name = e
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                let open = e.dir && self.expanded.contains(&e.path);
                let icon = if e.dir {
                    if open { "▾ " } else { "▸ " }
                } else {
                    "  "
                };
                let selected = self.selected.as_ref() == Some(&e.path);
                let menu_on =
                    matches!(&self.menu, Some((MenuKind::Entry(p, _), _)) if p == &e.path);
                let (path, path2) = (e.path.clone(), e.path.clone());
                let dir = e.dir;
                div()
                    .id(("entry", i))
                    .pl(px(8. + 14. * e.depth as f32))
                    .pr_2()
                    .py(px(2.))
                    .rounded_sm()
                    .cursor_pointer()
                    .whitespace_nowrap()
                    .when(selected || menu_on, |d| d.bg(theme::card_selected()))
                    .hover(|d| d.bg(theme::card_hover()))
                    .text_color(if e.dir { theme::text() } else { theme::dim() })
                    .child(format!("{icon}{name}"))
                    .on_click(cx.listener(move |this, _, _, cx| this.click(path.clone(), dir, cx)))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            this.menu = Some((MenuKind::Entry(path2.clone(), dir), ev.position));
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    )
                    .into_any_element()
            })
            .collect()
    }

    /// 元の文字（行番号と、色分けした行）。
    fn source_rows(&self) -> Vec<AnyElement> {
        let Content::Text { lines, spans, .. } = &self.content else {
            return vec![];
        };
        self.sel.begin();
        lines
            .iter()
            .enumerate()
            .map(|(i, l)| {
                let rich = Rich::highlighted(l, spans.get(i).map_or(&[][..], |s| &s[..]));
                div()
                    .flex()
                    .whitespace_nowrap()
                    .child(
                        div()
                            .w(px(48.))
                            .flex_shrink_0()
                            .text_color(theme::muted())
                            .child(format!("{}", i + 1)),
                    )
                    .child(self.sel.text((i as i64, 0), &rich, "\n", ""))
                    .into_any_element()
            })
            .collect()
    }

    /// Markdown のプレビュー（まとまりごとに 1 つ。見出しへ移るため、並びは doc と同じにする）。
    fn preview_rows(&self) -> Vec<AnyElement> {
        self.sel.begin();
        let sel = &self.sel;
        self.doc
            .iter()
            .enumerate()
            .map(|(bi, (item, _))| {
                let key = |sub: u32| -> Key { (bi as i64, sub) };
                let sep = "\n";
                let el: AnyElement = match item {
                    DocItem::Images(imgs) => {
                        let mut row = div().flex().flex_wrap().gap_2().py_1();
                        for (alt, src) in imgs {
                            row = row.child(match src {
                                ImgSrc::Local(p) => div()
                                    .flex()
                                    .flex_col()
                                    .max_w_full()
                                    .child(
                                        img(p.clone())
                                            .max_w(px(760.))
                                            .max_h(px(560.))
                                            .object_fit(ObjectFit::ScaleDown)
                                            .with_fallback({
                                                let alt = alt.clone();
                                                move || {
                                                    div()
                                                        .text_color(theme::warn())
                                                        .child(format!("🖼 表示できない画像: {alt}"))
                                                        .into_any_element()
                                                }
                                            }),
                                    )
                                    .when(!alt.is_empty(), |d| {
                                        d.child(
                                            div()
                                                .text_xs()
                                                .text_color(theme::muted())
                                                .child(alt.clone()),
                                        )
                                    })
                                    .into_any_element(),
                                ImgSrc::Remote(u) => {
                                    let mut r = Rich::default();
                                    r.push(
                                        &format!("🌐 外部の画像（読み込みません。押すとブラウザで開きます）: {}", if alt.is_empty() { u } else { alt }),
                                        markdown::Style {
                                            link: true,
                                            ..Default::default()
                                        },
                                    );
                                    r.links.push((0..r.text.len(), u.clone()));
                                    div().child(sel.text(key(0), &r, sep, "")).into_any_element()
                                }
                                ImgSrc::Missing(u) => div()
                                    .text_color(theme::warn())
                                    .child(format!("🖼 画像が見つかりません: {u}"))
                                    .into_any_element(),
                            });
                        }
                        row.into_any_element()
                    }
                    DocItem::Block(b) => block_view(sel, b, &mut |s| key(s), sep),
                };
                div().pb_2().child(el).into_any_element()
            })
            .collect()
    }

    fn content_menu(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let has = self.sel.has_selection();
        let mut v = vec![];
        v.push(menu_item("m-copy", "コピー（⌘C）", has).on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.copy_selection(cx)
            }),
        ));
        v.push(menu_item("m-all", "すべて選ぶ（⌘A）", true).on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.sel.select_all();
                this.menu = None;
                cx.notify();
            }),
        ));
        if let Some(Dest::Epic(id)) = self.default_dest() {
            v.push(
                menu_item(
                    "m-quote-epic",
                    &format!("選んだ範囲を Epic Agent（#{id}）へ引用して話す"),
                    has,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.quote_selection(Dest::Epic(id), cx)
                    }),
                ),
            );
        }
        if self.owner.is_some() {
            v.push(
                menu_item(
                    "m-quote-main",
                    "選んだ範囲を Main session へ引用して話す",
                    has,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.quote_selection(Dest::Main, cx)
                    }),
                ),
            );
        }
        v.into_iter().map(|d| d.into_any_element()).collect()
    }

    fn entry_menu(&self, p: &Path, dir: bool, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut v = vec![];
        let item = |id: &str, label: &str| menu_item(id, label, true);
        let (rel, abs) = (self.rel(p), p.display().to_string());
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        v.push(item("m-rel", "相対パスをコピー").on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.copy(rel.clone(), "相対パス", cx)
            }),
        ));
        v.push(item("m-abs", "絶対パスをコピー").on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.copy(abs.clone(), "絶対パス", cx)
            }),
        ));
        v.push(item("m-name", "名前をコピー").on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.copy(name.clone(), "名前", cx)
            }),
        ));
        let p1 = p.to_path_buf();
        v.push(item("m-finder", "Finder で表示").on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.open_with_app(&p1, true, cx)
            }),
        ));
        if !dir {
            let p2 = p.to_path_buf();
            v.push(item("m-open", "既定のアプリで開く").on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.open_with_app(&p2, false, cx)
                }),
            ));
        }
        if let Some(Dest::Epic(id)) = self.default_dest() {
            let p3 = p.to_path_buf();
            v.push(
                item(
                    "m-talk-epic",
                    &format!("このパスについて Epic Agent（#{id}）に話す"),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.talk_about(Dest::Epic(id), &p3, cx)
                    }),
                ),
            );
        }
        if self.owner.is_some() {
            let p4 = p.to_path_buf();
            v.push(
                item("m-talk-main", "このパスについて Main session に話す").on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.talk_about(Dest::Main, &p4, cx)
                    }),
                ),
            );
        }
        v.into_iter().map(|d| d.into_any_element()).collect()
    }

    fn menu_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (kind, at) = self.menu.as_ref()?;
        let (title, items) = match kind {
            MenuKind::Entry(p, dir) => (self.rel(p), self.entry_menu(p, *dir, cx)),
            MenuKind::Content => (
                match self.selected_lines() {
                    Some((a, b)) => format!("選んだ範囲（{a}〜{b} 行目）"),
                    None => "文字を選んでいません".into(),
                },
                self.content_menu(cx),
            ),
        };
        Some(
            gpui::deferred(
                div()
                    .absolute()
                    .left(at.x)
                    .top(at.y)
                    .w(px(360.))
                    .p_1()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::panel())
                    .shadow_lg()
                    .occlude()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .px_3()
                            .py_1()
                            .text_xs()
                            .truncate()
                            .text_color(theme::dim())
                            .child(title),
                    )
                    .children(items),
            )
            .into_any_element(),
        )
    }
}

fn menu_item(id: &str, label: &str, enabled: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(SharedString::from(id.to_string()))
        .px_3()
        .py_1()
        .rounded_md()
        .when(enabled, |d| {
            d.cursor_pointer().hover(|d| d.bg(theme::card_hover()))
        })
        .when(!enabled, |d| d.text_color(theme::muted()))
        .child(label.to_string())
}

/// Markdown の 1 まとまりを描く（文字は `sel` に登録して選べるようにする）。
fn block_view(
    sel: &Selection,
    b: &Block,
    key: &mut dyn FnMut(u32) -> Key,
    sep: &'static str,
) -> AnyElement {
    let mut sub: u32 = 0;
    let mut next = || {
        let k = key(sub);
        sub += 1;
        k
    };
    match b {
        Block::Heading(level, r) => div()
            .mt_2()
            .font_weight(FontWeight::BOLD)
            .text_size(match level {
                1 => px(22.),
                2 => px(18.),
                3 => px(15.),
                _ => px(14.),
            })
            .when(*level <= 2, |d| {
                d.pb_1().border_b_1().border_color(theme::border())
            })
            .child(sel.text(next(), r, sep, ""))
            .into_any_element(),
        Block::Para(r) => div().child(sel.text(next(), r, sep, "")).into_any_element(),
        Block::Item {
            depth,
            marker,
            body,
        } => div()
            .flex()
            .gap_1()
            .pl(px(*depth as f32 * 16.))
            .child(
                div()
                    .flex_shrink_0()
                    .text_color(theme::dim())
                    .child(marker.clone()),
            )
            .child(div().flex_1().min_w_0().child(sel.text(
                next(),
                body,
                sep,
                &format!("{}{marker} ", "  ".repeat(*depth)),
            )))
            .into_any_element(),
        Block::Code { lang, text } => {
            let l = Lang::for_name(lang);
            let lines: Vec<String> = text.lines().map(|x| x.replace('\t', "    ")).collect();
            let spans = highlight::highlight(l, &lines);
            let mut rich = Rich::default();
            for (i, (line, sp)) in lines.iter().zip(spans.iter()).enumerate() {
                if i > 0 {
                    rich.push("\n", markdown::Style::default());
                }
                let r = Rich::highlighted(line, sp);
                let mut at = 0;
                for (n, st) in &r.runs {
                    rich.push(&r.text[at..at + n], *st);
                    at += n;
                }
            }
            div()
                .flex()
                .flex_col()
                .rounded_md()
                .bg(theme::card())
                .border_1()
                .border_color(theme::border())
                .when(!lang.is_empty(), |d| {
                    d.child(
                        div()
                            .px_2()
                            .pt(px(2.))
                            .text_xs()
                            .text_color(theme::muted())
                            .child(lang.clone()),
                    )
                })
                .child(
                    div()
                        .px_2()
                        .py_1()
                        .font_family(theme::mono())
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .child(sel.text(next(), &rich, sep, "")),
                )
                .into_any_element()
        }
        Block::Quote(r) => div()
            .pl_2()
            .border_l_2()
            .border_color(theme::border())
            .text_color(theme::dim())
            .child(sel.text(next(), r, sep, ""))
            .into_any_element(),
        Block::Table {
            aligns,
            header,
            rows,
        } => {
            let mut t = div()
                .flex()
                .flex_col()
                .rounded_md()
                .border_1()
                .border_color(theme::border());
            for (ri, row) in std::iter::once(header).chain(rows.iter()).enumerate() {
                let mut r = div()
                    .flex()
                    .when(ri > 0, |d| d.border_t_1().border_color(theme::border()))
                    .when(ri == 0, |d| {
                        d.bg(theme::card()).font_weight(FontWeight::BOLD)
                    });
                for (ci, cell) in row.iter().enumerate() {
                    let csep = if ci > 0 { "\t" } else { "\n" };
                    let align = aligns.get(ci).copied().unwrap_or(Align::Left);
                    r = r.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .px_1()
                            .py(px(2.))
                            .when(ci > 0, |d| d.border_l_1().border_color(theme::border()))
                            .text_align(match align {
                                Align::Left => gpui::TextAlign::Left,
                                Align::Center => gpui::TextAlign::Center,
                                Align::Right => gpui::TextAlign::Right,
                            })
                            .child(sel.text(next(), cell, csep, "")),
                    );
                }
                t = t.child(r);
            }
            t.into_any_element()
        }
        Block::Rule => div()
            .my_1()
            .h(px(1.))
            .bg(theme::border())
            .into_any_element(),
    }
}

impl Render for Explorer {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(a) = self.pending_anchor.take()
            && !self.scroll_to_anchor(&a)
        {
            self.flash(format!("見出しが見つかりません: #{a}"));
        }
        if self
            .flash
            .as_ref()
            .is_some_and(|(at, _)| at.elapsed() > Duration::from_secs(4))
        {
            self.flash = None;
        }
        let rows = self.tree(cx);
        let mode = self.shown_mode();
        let is_md = self.is_markdown();
        let body: Vec<AnyElement> = match (&self.content, mode) {
            (Content::Image(p), _) => vec![
                img(p.clone())
                    .max_w_full()
                    .object_fit(ObjectFit::ScaleDown)
                    .with_fallback(|| {
                        div()
                            .text_color(theme::warn())
                            .child("表示できない画像です")
                            .into_any_element()
                    })
                    .into_any_element(),
            ],
            (Content::Text { .. }, Mode::Preview) => self.preview_rows(),
            (Content::Text { .. }, Mode::Source) => self.source_rows(),
            (Content::Empty, _) => vec![],
        };
        let title = self
            .selected
            .as_ref()
            .map(|p| self.rel(p))
            .unwrap_or_else(|| "ファイルを選んでください".into());
        let has_sel = self.sel.has_selection();
        let dest = self.default_dest();
        let menu = self.menu_view(cx);
        let flash = self.flash.as_ref().map(|(_, s)| s.clone());
        let preview = div()
            .id("preview")
            .flex_1()
            .min_h_0()
            .p_3()
            .overflow_scroll()
            .track_scroll(&self.scroll)
            .track_focus(&self.focus)
            .key_context("Selectable")
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(|this, _: &CopySelection, _, cx| this.copy_selection(cx)))
            .on_action(cx.listener(|this, _: &SelectAllText, _, cx| {
                this.sel.select_all();
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    this.menu = None;
                    this.sel.mouse_down(e.position, e.modifiers.shift);
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    this.menu = Some((MenuKind::Content, e.position));
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                if this.sel.mouse_move(e.position) {
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, e: &MouseUpEvent, _, cx| {
                    if let Some(url) = this.sel.mouse_up(e.position) {
                        this.follow(&url, cx);
                    }
                    cx.notify();
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, e: &MouseUpEvent, _, _| {
                    this.sel.mouse_up(e.position);
                }),
            )
            .when(mode == Mode::Source, |d| {
                d.font_family(theme::mono())
                    .text_size(px(12.))
                    .line_height(px(17.))
            })
            .when(mode == Mode::Preview, |d| {
                d.text_size(px(14.)).line_height(px(21.)).px_6()
            })
            .children(body);
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme::bg())
            .text_color(theme::text())
            .text_size(px(13.))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.menu.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(40.))
                    .px_3()
                    .border_b_1()
                    .border_color(theme::border())
                    .bg(theme::panel())
                    .child(div().w(px(5.)).h(px(20.)).rounded_sm().bg(rgb(self.color)))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Explorer"))
                    .child(
                        div()
                            .text_color(theme::dim())
                            .child(short_path(&self.root.display().to_string())),
                    )
                    .when_some(self.owner.as_ref().and_then(|o| o.epic), |d, id| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(theme::dim())
                                .child(format!("Epic #{id} の worktree")),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        small_button("reload", "読み直す", false).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.rebuild();
                                if let Some(p) = this.selected.clone() {
                                    this.load(&p);
                                }
                                cx.notify();
                            },
                        )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("tree")
                            .w(px(320.))
                            .flex_shrink_0()
                            .p_2()
                            .border_r_1()
                            .border_color(theme::border())
                            .overflow_y_scroll()
                            .children(rows),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .px_3()
                                    .py_1()
                                    .min_h(px(34.))
                                    .border_b_1()
                                    .border_color(theme::border())
                                    .when(!self.back.is_empty(), |d| {
                                        d.child(small_button("back", "← 戻る", false).on_click(
                                            cx.listener(|this, _, _, cx| this.go_back(cx)),
                                        ))
                                    })
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_xs()
                                            .text_color(theme::dim())
                                            .child(SharedString::from(title)),
                                    )
                                    .when(has_sel && dest.is_some(), |d| {
                                        let dest = dest.unwrap_or(Dest::Main);
                                        let label = match dest {
                                            Dest::Epic(id) => {
                                                format!("選んだ範囲を Epic Agent（#{id}）へ引用")
                                            }
                                            Dest::Main => "選んだ範囲を Main session へ引用".into(),
                                        };
                                        d.child(small_button("quote", &label, false).on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.quote_selection(dest, cx)
                                            }),
                                        ))
                                    })
                                    .when(is_md, |d| {
                                        d.child(
                                            small_button(
                                                "mode-preview",
                                                "プレビュー",
                                                mode == Mode::Preview,
                                            )
                                            .on_click(
                                                cx.listener(|this, _, _, cx| {
                                                    this.set_mode(Mode::Preview, cx)
                                                }),
                                            ),
                                        )
                                        .child(
                                            small_button(
                                                "mode-source",
                                                "元の文字",
                                                mode == Mode::Source,
                                            )
                                            .on_click(
                                                cx.listener(|this, _, _, cx| {
                                                    this.set_mode(Mode::Source, cx)
                                                }),
                                            ),
                                        )
                                    }),
                            )
                            .when_some(self.note.clone(), |d, n| {
                                d.child(div().px_3().text_xs().text_color(theme::warn()).child(n))
                            })
                            .child(preview),
                    ),
            )
            .when_some(flash, |d, f| {
                d.child(
                    div()
                        .absolute()
                        .bottom(px(16.))
                        .right(px(16.))
                        .px_3()
                        .py_2()
                        .rounded_md()
                        .bg(theme::card_selected())
                        .border_1()
                        .border_color(theme::accent())
                        .child(f),
                )
            })
            .children(menu)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quote_has_path_lines_and_text() {
        assert_eq!(
            quote_text("crates/a.rs", Some((12, 14)), "fn a() {}\n", "rust"),
            "引用（crates/a.rs:12-14）:\n```rust\nfn a() {}\n```\n\n"
        );
        assert_eq!(
            quote_text("docs/a.md", Some((3, 3)), "一行", ""),
            "引用（docs/a.md:3）:\n```\n一行\n```\n\n"
        );
        // 本文に ``` があれば、それより長い ` で囲む
        assert_eq!(
            quote_text("/w/a.md", None, "```sh\nls\n```", "markdown"),
            "引用（/w/a.md）:\n````markdown\n```sh\nls\n```\n````\n\n"
        );
    }

    #[test]
    fn links_resolve_inside_root_only() {
        let root = Path::new("/w");
        let doc = Path::new("/w/docs/a.md");
        assert_eq!(
            resolve_local(root, doc, "b.md"),
            Some(PathBuf::from("/w/docs/b.md"))
        );
        assert_eq!(
            resolve_local(root, doc, "../img/x%20y.png"),
            Some(PathBuf::from("/w/img/x y.png"))
        );
        assert_eq!(
            resolve_local(root, doc, "/specs/s.md"),
            Some(PathBuf::from("/w/specs/s.md"))
        );
        assert_eq!(resolve_local(root, doc, "../../etc/passwd"), None);
        assert_eq!(rel_path(root, Path::new("/w/docs/a.md")), "docs/a.md");
        assert_eq!(rel_path(root, root), ".");
    }

    #[test]
    fn preview_maps_images_and_source_lines() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("docs/img")).unwrap();
        std::fs::write(root.join("docs/img/a.png"), b"png").unwrap();
        let src =
            "# 題\n\n![図](img/a.png)\n\n![外](https://example.com/x.png) ![無](none.png)\n\n本文";
        let doc = build_doc(src, &root.join("docs/a.md"), root);
        assert_eq!(doc.len(), 4);
        let DocItem::Images(a) = &doc[1].0 else {
            panic!("画像の段落")
        };
        assert_eq!(a[0].1, ImgSrc::Local(root.join("docs/img/a.png")));
        let DocItem::Images(b) = &doc[2].0 else {
            panic!("画像の段落")
        };
        assert_eq!(b[0].1, ImgSrc::Remote("https://example.com/x.png".into()));
        assert_eq!(b[1].1, ImgSrc::Missing("none.png".into()));
        assert_eq!(doc[3].1, 6..7);
    }
}

//! Explorer: エージェントの成果物を確かめるための、別ウィンドウのファイル閲覧。
//!
//! - 左にフォルダの一覧（右クリックでパスのコピー・Finder で表示・Epic Agent に話すなど）
//! - 右に選んだファイルの中身（テキストは先頭 2,000 行まで。コードは色分けする）。画像はそのまま表示する
//! - Markdown は「プレビュー」と「元の文字」を切り替えて見る（既定はプレビュー）
//! - 中身の文字はマウスで選んで ⌘C でコピーでき、選んだ範囲をパス・行の範囲付きで Epic Agent
//!   （または Main session）への入力欄に引用できる

mod doc;
mod git_tree;

use super::components::{Flash, menu_item, menu_panel, menu_title, toast};
use super::highlight::{self, Lang, Spans};
use super::markdown::{self, Align, Block, Rich};
use super::selectable::{CopySelection, Key, Pos, SelectAllText, Selection};
use super::{short_path, theme, workspace};
use gpui::{
    AnyElement, App, Bounds, ClipboardItem, Context, CursorStyle, FocusHandle, FontWeight,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollHandle,
    SharedString, Window, WindowBounds, WindowHandle, WindowOptions, div, prelude::*, px, rgb,
    size,
};
use std::ops::Range;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

pub use doc::quote_text;
use doc::{build_doc, decode, fence_lang, git_walk, rel_path, resolve_local, walk};
use git_tree::Kind;
pub use git_tree::{Snapshot, resolve_branch};

const MAX_PREVIEW_BYTES: u64 = 2 * 1024 * 1024;
const MAX_LINES: usize = 2000;
const HIDDEN: &[&str] = &[".git", "target", "node_modules", ".DS_Store"];
use crate::ui::image_view::IMAGE_EXT;
/// Markdown のプレビューの画像の高さの上限（幅は欄に収まるよう縮める）。
const PREVIEW_IMG_MAX_H: f32 = 1200.;
/// 画像のファイルを選んだときの高さの上限。
const IMAGE_MAX_H: f32 = 2400.;

/// コミットを読むだけで見ているときに、実ファイルが要る操作を断るわけ。
const READ_ONLY_NOTE: &str = "ブランチのコミットを読むだけで開いているため、手元のファイルがありません（Finder・アプリで開くは使えません）";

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
    let _ = open_window(root, file, color, owner, false, None, cx);
}

/// ブランチの先頭のコミットを、checkout せずに読むだけで開く（ブランチの画面の「Explorer」）。
/// ブランチが git に無いなどで読めなければ Err（わけ）。
pub fn open_branch(
    repo: &Path,
    branch: &str,
    color: u32,
    owner: Option<Owner>,
    cx: &mut App,
) -> Result<WindowHandle<Explorer>, String> {
    let snap = Snapshot::open(repo, branch)?;
    open_window(
        repo.display().to_string(),
        None,
        color,
        owner,
        false,
        Some(snap),
        cx,
    )
    .ok_or_else(|| "ウィンドウを開けませんでした".to_string())
}

/// Project の「Explorer」ボタンで開く Explorer（押すたびに場所が切り替わる）。
pub fn open_for_project(
    root: String,
    color: u32,
    owner: Option<Owner>,
    cx: &mut App,
) -> Option<WindowHandle<Explorer>> {
    open_window(root, None, color, owner, true, None, cx)
}

fn open_window(
    root: String,
    file: Option<PathBuf>,
    color: u32,
    owner: Option<Owner>,
    following: bool,
    snap: Option<Snapshot>,
    cx: &mut App,
) -> Option<WindowHandle<Explorer>> {
    let title = match &snap {
        Some(s) => branch_title(s),
        None => window_title(&root),
    };
    let bounds = Bounds::centered(None, size(px(1100.), px(760.)), cx);
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some(title.into()),
                ..Default::default()
            }),
            ..Default::default()
        },
        |_, cx| {
            cx.new(|cx| {
                let mut e = Explorer::new(PathBuf::from(root), color, owner, snap, cx);
                e.following = following;
                if let Some(f) = file {
                    e.select(f);
                }
                e
            })
        },
    )
    .ok()
}

fn window_title(root: &str) -> String {
    format!("Explorer — {}", short_path(root))
}

/// ブランチを読むだけで開いたウィンドウの題。
fn branch_title(s: &Snapshot) -> String {
    format!(
        "Explorer — ブランチ {} の {}（読むだけ）",
        s.branch,
        s.short()
    )
}

struct Entry {
    path: PathBuf,
    depth: usize,
    dir: bool,
    /// 名前の後ろに添える印（git の木の symlink・submodule）
    mark: Option<&'static str>,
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
    /// mermaid のコードブロック（描けなければ元のコードブロックを出す）
    Mermaid(Block),
    /// 文書に直接書いた `<svg>…</svg>`（元の文字）
    Svg(String),
    /// 文書の頭の frontmatter（キーと値。既定は閉じた折りたたみ）
    Frontmatter(Vec<(String, String)>),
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
    flash: Flash,
    /// リンクで移る前に見ていたファイル（「← 戻る」）
    back: Vec<PathBuf>,
    /// 読み込んだ後に移る見出し（`a.md#見出し`）
    pending_anchor: Option<String>,
    /// Project の「Explorer」ボタンで場所が切り替わるウィンドウか
    following: bool,
    /// プレビューで開閉を切り替えた `<details>`（まとまりの番号と、その中の何番目か。ファイルを読むと空にする）
    toggled_details: Vec<(usize, usize)>,
    /// プレビューで frontmatter を開いているか（既定は閉じる。ファイルを読むと閉じる）
    frontmatter_open: bool,
    /// ブランチの先頭のコミットを読むだけで見ているとき、その木（None はふつうのディレクトリ）
    snap: Option<Snapshot>,
    /// 開いた後にブランチが進んだと分かったときの、新しい先頭（短い id）
    head_moved: Option<String>,
}

impl Explorer {
    fn new(
        root: PathBuf,
        color: u32,
        owner: Option<Owner>,
        snap: Option<Snapshot>,
        cx: &mut Context<Self>,
    ) -> Self {
        // コミットの中身は Epic の worktree ではないので、引用の既定の送り先は Main session にする
        let owner = match (&snap, owner) {
            (Some(_), Some(o)) => Some(Owner { epic: None, ..o }),
            (_, o) => o,
        };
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
            flash: Flash::default(),
            back: vec![],
            pending_anchor: None,
            following: false,
            toggled_details: vec![],
            frontmatter_open: false,
            snap,
            head_moved: None,
        };
        e.rebuild();
        e
    }

    /// 木の中の相対パス（コミットを読んでいるときだけ。根の外は None）。
    fn snap_node(&self, p: &Path) -> Option<git_tree::Node> {
        let s = self.snap.as_ref()?;
        s.node(&s.rel_of(&self.root, p)?)
    }

    /// フォルダか（コミットを読んでいるときは木で決める）。
    fn is_dir(&self, p: &Path) -> bool {
        match &self.snap {
            Some(_) => self.snap_node(p).is_some_and(|n| n.kind == Kind::Dir),
            None => p.is_dir(),
        }
    }

    /// あるか（コミットを読んでいるときは木で決める）。
    fn exists(&self, p: &Path) -> bool {
        match &self.snap {
            Some(_) => self.snap_node(p).is_some(),
            None => p.exists(),
        }
    }

    /// 開いた後にブランチが進んでいないか確かめ、進んでいれば見出しに出す（同じブランチの「Explorer」を押し直したとき）。
    pub fn check_head(&mut self, cx: &mut Context<Self>) {
        let Some(s) = &self.snap else { return };
        self.head_moved = match resolve_branch(&s.repo, &s.branch) {
            Ok(c) if c != s.commit => Some(c[..c.len().min(7)].to_string()),
            _ => None,
        };
        cx.notify();
    }

    /// 「新しい先頭で開き直す」: ブランチの今の先頭を読み直す（選んでいたファイルが残っていれば開き直す）。
    fn reopen_head(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = &self.snap else { return };
        match Snapshot::open(&s.repo, &s.branch) {
            Ok(new) if new.commit == s.commit => {
                self.head_moved = None;
                self.flash(format!("先頭は変わっていません（{}）", s.short()));
            }
            Ok(new) => {
                window.set_window_title(&branch_title(&new));
                self.flash(format!("新しい先頭 {} で開き直しました", new.short()));
                self.snap = Some(new);
                self.head_moved = None;
                self.back.clear();
                let expanded = std::mem::take(&mut self.expanded);
                self.expanded = expanded.into_iter().filter(|p| self.is_dir(p)).collect();
                self.rebuild();
                match self.selected.clone() {
                    Some(p) if self.exists(&p) => self.load(&p),
                    _ => {
                        self.selected = None;
                        self.content = Content::Empty;
                        self.doc.clear();
                        self.note = None;
                    }
                }
            }
            Err(e) => self.flash(e),
        }
        cx.notify();
    }

    /// 見る場所を `root` に移す（別の Project の「Explorer」を押したとき）。
    /// 同じ場所なら何もしない（開いているフォルダ・選んでいるファイルをそのまま残す）。
    pub fn retarget(
        &mut self,
        root: PathBuf,
        owner: Option<Owner>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if root == self.root {
            return;
        }
        window.set_window_title(&window_title(&root.display().to_string()));
        self.expanded = vec![root.clone()];
        self.root = root;
        self.owner = owner;
        self.snap = None;
        self.head_moved = None;
        self.selected = None;
        self.content = Content::Empty;
        self.doc.clear();
        self.toggled_details.clear();
        self.frontmatter_open = false;
        self.note = None;
        self.sel.clear();
        self.scroll.set_offset(gpui::point(px(0.), px(0.)));
        self.menu = None;
        self.back.clear();
        self.pending_anchor = None;
        self.rebuild();
        cx.notify();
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
        match &self.snap {
            Some(s) => git_walk(s, &self.root, &self.root, 0, &self.expanded, &mut out),
            None => walk(&self.root, 0, &self.expanded, &mut out),
        }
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
        self.toggled_details.clear();
        self.note = None;
        self.sel.clear();
        self.scroll.set_offset(gpui::point(px(0.), px(0.)));
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        if self.snap.is_some() {
            self.load_git(path, &ext);
            return;
        }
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

    /// コミットの中のファイルを読む（大きなもの・バイナリ・symlink・submodule・LFS のポインタの扱いは git_tree.rs と docs）。
    fn load_git(&mut self, path: &Path, ext: &str) {
        let Some(n) = self.snap_node(path) else {
            self.note = Some("このコミットの中にありません".into());
            return;
        };
        let Some(s) = self.snap.clone() else { return };
        match n.kind {
            Kind::Dir => {}
            Kind::Submodule => {
                self.note = Some(format!(
                    "submodule です（コミット {}）。中身はこのリポジトリに無いため表示しません",
                    &n.oid[..n.oid.len().min(7)]
                ))
            }
            Kind::Symlink => {
                let target = s
                    .read(&n, 4096)
                    .map(|b| String::from_utf8_lossy(&b).into_owned())
                    .unwrap_or_default();
                self.note = Some(format!(
                    "symlink です（リンク先: {target}）。読むだけの表示ではリンク先をたどりません"
                ));
            }
            Kind::File if IMAGE_EXT.contains(&ext) => {
                match s.image_file(
                    &n,
                    ext,
                    &git_tree::image_cache(),
                    crate::ui::image_view::MAX_BYTES,
                ) {
                    Ok(p) => self.content = Content::Image(p),
                    Err(e) => self.note = Some(e),
                }
            }
            Kind::File if n.size > MAX_PREVIEW_BYTES => {
                self.note = Some(format!(
                    "大きすぎるため表示しません（{} KB）",
                    n.size / 1024
                ))
            }
            Kind::File => match s.read(&n, MAX_PREVIEW_BYTES) {
                Ok(bytes) => {
                    let lfs = git_tree::is_lfs_pointer(&bytes);
                    match String::from_utf8(bytes) {
                        Ok(t) => self.set_text(path, t),
                        Err(_) => self.note = Some("テキストではないため表示しません".into()),
                    }
                    if lfs {
                        self.note = Some(
                            "Git LFS のポインタです（実体は git のオブジェクトに無いため、ポインタの中身を出します）"
                                .into(),
                        );
                    }
                }
                Err(e) => self.note = Some(e),
            },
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
            let (snap, root) = (self.snap.as_ref(), &self.root);
            // 画像は、コミットを読んでいるときは同じコミットの中から（キャッシュに書き出して）出す
            let image = |p: &Path| -> Option<PathBuf> {
                match snap {
                    Some(s) => doc::snap_image(s, root, p, &git_tree::image_cache()),
                    None => p.is_file().then(|| p.to_path_buf()),
                }
            };
            self.doc = build_doc(&s, path, &self.root, &image);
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
        self.flash.set(s);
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
            Some(target) if self.is_dir(&target) => {
                if !self.expanded.contains(&target) {
                    self.expanded.push(target.clone());
                }
                self.select_dir(target);
            }
            Some(target) if self.exists(&target) => {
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

    /// プレビューの `<details>` を開く・閉じる。
    fn toggle_details(&mut self, id: (usize, usize)) {
        match self.toggled_details.iter().position(|x| *x == id) {
            Some(i) => {
                self.toggled_details.remove(i);
            }
            None => self.toggled_details.push(id),
        }
        // 描くまとまりが変わるので、選択の鍵がずれないよう選択を外す
        self.sel.clear();
    }

    /// 見出しへ移る（プレビューで見ているとき）。見つかれば true。
    /// 脚注の参照（`#fn-1` など）は、文書の末尾の脚注の並びへ移る。
    fn scroll_to_anchor(&mut self, anchor: &str) -> bool {
        let want = decode(anchor).to_lowercase();
        if want.starts_with("fn-")
            && let Some(i) = self
                .doc
                .iter()
                .position(|(item, _)| matches!(item, DocItem::Block(Block::Footnotes(_))))
        {
            self.mode = Mode::Preview;
            self.scroll.scroll_to_top_of_item(i);
            return true;
        }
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
        // コミットを読んでいるときは `<短いコミット>:<相対パス>`（git show でそのまま読める形）
        if let Some(s) = &self.snap {
            return format!("{}:{}", s.short(), self.rel(p));
        }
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

    /// ホワイトボードの窓で開く（`create` なら `p` のフォルダに新しく作ってから）。
    fn open_board(&mut self, p: PathBuf, create: bool, cx: &mut Context<Self>) {
        self.menu = None;
        let path = if create {
            match crate::ui::whiteboard::create(&p) {
                Ok(f) => {
                    self.rebuild();
                    self.select(f.clone());
                    f
                }
                Err(e) => {
                    self.flash(format!("ホワイトボードを作れませんでした: {e}"));
                    cx.notify();
                    return;
                }
            }
        } else {
            p
        };
        let root = self.root.clone();
        let owner = self.owner.clone();
        if let Err(e) = crate::ui::whiteboard::open_from_explorer(path, root, owner, cx) {
            self.flash(format!("ホワイトボードを開けませんでした: {e}"));
        }
        cx.notify();
    }

    /// 既定のアプリで開く（動いてしまうものは Finder で示すだけ）。
    fn open_with_app(&mut self, p: &Path, reveal: bool, cx: &mut Context<Self>) {
        self.menu = None;
        if self.snap.is_some() {
            self.flash(READ_ONLY_NOTE);
            cx.notify();
            return;
        }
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

    /// 「読み直す」: 木と開いているファイルを読み直す。埋め込みの画像もファイルから読み直させる
    /// （gpui は画像をパスだけで覚えているので、同じ名前で作り直した図が古いまま出ないように）。
    fn reload(&mut self, cx: &mut Context<Self>) {
        crate::ui::image_view::reload_all();
        self.rebuild();
        if let Some(p) = self.selected.clone() {
            self.load(&p);
        }
        cx.notify();
    }

    // ---- 開発用の命令 ------------------------------------------------------------

    /// 画面確認用の命令（dev.rs の `xp …`）。
    pub fn dev_command(&mut self, line: &str, cx: &mut Context<Self>) {
        let (a, rest) = line.split_once(' ').unwrap_or((line, ""));
        let rest = rest.trim();
        match a {
            // reload: 「読み直す」を押したのと同じ
            "reload" => self.reload(cx),
            // select <根からの相対パス>
            "select" => {
                self.menu = None;
                let p = self.root.join(rest);
                self.select(p);
            }
            // details-first: プレビューの最初の `<details>`（とその中の入れ子）を押したのと同じ（開閉の見た目の確かめ用）
            "details-first" => {
                if let Some(bi) = self
                    .doc
                    .iter()
                    .position(|(item, _)| matches!(item, DocItem::Block(Block::Details { .. })))
                {
                    self.toggle_details((bi, 0));
                    self.toggle_details((bi, 1));
                }
            }
            "mode" => {
                let m = if rest == "source" {
                    Mode::Source
                } else {
                    Mode::Preview
                };
                self.set_mode(m, cx);
            }
            // figure 2: プレビューの 2 番目の図（mermaid・直接の SVG。1 始まり）を押したのと同じ
            "figure" => {
                let n: usize = rest.parse().unwrap_or(1);
                let found = self
                    .doc
                    .iter()
                    .filter_map(|(item, _)| match item {
                        DocItem::Mermaid(Block::Code { text, .. }) => Some(
                            crate::ui::diagram::mermaid(
                                text,
                                theme_is_dark(),
                                &crate::ui::diagram::hex(theme::card()),
                            )
                            .map(|f| {
                                (
                                    format!(
                                        "mermaid の図（{}）",
                                        crate::ui::diagram::mermaid_kind(text)
                                    ),
                                    f,
                                )
                            }),
                        ),
                        DocItem::Svg(text) => {
                            Some(crate::ui::diagram::svg(text).map(|f| ("SVG".to_string(), f)))
                        }
                        _ => None,
                    })
                    .nth(n.saturating_sub(1));
                match found {
                    Some(Ok((name, fig))) => crate::ui::image_view::open_figure(name, fig, cx),
                    _ => eprintln!("ccc2: {n} 番目の図はありません・描けません"),
                }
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
                let dir = self.is_dir(&p);
                self.menu = Some((MenuKind::Entry(p, dir), gpui::point(px(120.), px(140.))));
            }
            "menu-content" => {
                self.menu = Some((MenuKind::Content, gpui::point(px(520.), px(200.))));
            }
            "link" => self.follow(rest, cx),
            // 押し直したときと同じく、ブランチが進んだか確かめる
            "check-head" => self.check_head(cx),
            // frontmatter の開閉
            "frontmatter" => self.frontmatter_open = !self.frontmatter_open,
            // scroll <px>: プレビューを上から px だけ下へ送る
            "scroll" => {
                let y: f32 = rest.parse().unwrap_or(0.);
                self.scroll.set_offset(gpui::point(px(0.), px(-y)));
            }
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

// ---- 描画 ------------------------------------------------------------

pub(crate) fn small_button(id: &str, label: &str, active: bool) -> gpui::Stateful<gpui::Div> {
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
                    .flex()
                    .items_center()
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
                    .when_some(e.mark, |d, m| {
                        d.child(div().pl_1().text_xs().text_color(theme::muted()).child(m))
                    })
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
    fn preview_rows(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        self.sel.begin();
        let sel = &self.sel;
        let toggled = &self.toggled_details[..];
        self.doc
            .iter()
            .enumerate()
            .map(|(bi, (item, _))| {
                let key = |sub: u32| -> Key { (bi as i64, sub) };
                let sep = "\n";
                let view = || View::new(sel, bi, toggled, cx);
                let el: AnyElement = match item {
                    DocItem::Images(imgs) => {
                        let mut row = div().flex().flex_wrap().gap_2().py_1();
                        for (alt, src) in imgs {
                            row = row.child(match src {
                                ImgSrc::Local(p) => crate::ui::image_view::thumb(
                                    format!("xp-img-{bi}-{}", p.display()),
                                    p,
                                    alt,
                                    PREVIEW_IMG_MAX_H,
                                ),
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
                    DocItem::Block(b) => block_view(&mut view(), b),
                    DocItem::Frontmatter(items) => {
                        frontmatter_view(&mut view(), items, self.frontmatter_open)
                    }
                    DocItem::Mermaid(b) => {
                        let Block::Code { text, .. } = b else {
                            unreachable!()
                        };
                        let bg = crate::ui::diagram::hex(theme::card());
                        match crate::ui::diagram::mermaid(text, theme_is_dark(), &bg) {
                            Ok(fig) => figure_box(
                                ("xp-fig", bi),
                                format!("mermaid の図（{}）", crate::ui::diagram::mermaid_kind(text)),
                                &fig,
                                theme::card(),
                            ),
                            Err(why) => failed(
                                &format!("mermaid の図（{}）", crate::ui::diagram::mermaid_kind(text)),
                                &why,
                                block_view(&mut view(), b),
                            ),
                        }
                    }
                    DocItem::Svg(text) => match crate::ui::diagram::svg(text) {
                        // 色を決めていない SVG が多い（黒い線・文字）ので、テーマによらず白い地に置く
                        Ok(fig) => figure_box(("xp-fig", bi), "SVG".into(), &fig, gpui::rgb(0xffffff)),
                        Err(why) => failed(
                            "SVG",
                            &why,
                            block_view(
                                &mut view(),
                                &Block::Code {
                                    lang: "svg".into(),
                                    text: text.clone(),
                                },
                            ),
                        ),
                    },
                };
                // 続く箇条書きの項目の間は詰める（ほかのまとまりの間は空ける）
                let item = |i: usize| {
                    matches!(self.doc.get(i), Some((DocItem::Block(Block::Item { .. }), _)))
                };
                div()
                    .map(|d| if item(bi) && item(bi + 1) { d.pb(px(4.)) } else { d.pb_3() })
                    .child(el)
                    .into_any_element()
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
        v.push(menu_item("m-all", "すべて選択（⌘A）", true).on_mouse_down(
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
                    format!("選んだ範囲を Epic Agent（#{id}）へ引用して話す"),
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
        // コミットを読んでいるときは、絶対パスの代わりに `<短いコミット>:<相対パス>`
        let (rel, abs) = (
            self.rel(p),
            match &self.snap {
                Some(_) => self.path_for(Dest::Main, p),
                None => p.display().to_string(),
            },
        );
        let abs_label = if self.snap.is_some() {
            "コミットの中の場所をコピー（短いコミット:パス）"
        } else {
            "絶対パスをコピー"
        };
        let abs_what = if self.snap.is_some() {
            "コミットの中の場所"
        } else {
            "絶対パス"
        };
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
        v.push(item("m-abs", abs_label).on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.copy(abs.clone(), abs_what, cx)
            }),
        ));
        v.push(item("m-name", "名前をコピー").on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.copy(name.clone(), "名前", cx)
            }),
        ));
        if self.snap.is_some() {
            // 実ファイルが要る操作は出さず、わけだけを（押せない形で）出す
            v.push(menu_item(
                "m-readonly",
                "読むだけ: Finder・アプリで開くは使えません（手元のファイルがありません）",
                false,
            ));
        }
        let p1 = p.to_path_buf();
        if self.snap.is_none() {
            v.push(item("m-finder", "Finder で表示").on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.open_with_app(&p1, true, cx)
                }),
            ));
        }
        if !dir && self.snap.is_none() {
            let p2 = p.to_path_buf();
            v.push(item("m-open", "既定のアプリで開く").on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.open_with_app(&p2, false, cx)
                }),
            ));
        }
        if self.snap.is_none() {
            // ホワイトボード（docs/ccc2-whiteboard.md）: .excalidraw を窓で開く・フォルダに新しく作る
            let p5 = p.to_path_buf();
            if !dir && crate::ui::whiteboard::is_board(p) {
                v.push(item("m-board", "ホワイトボードで開く").on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.open_board(p5.clone(), false, cx)
                    }),
                ));
            } else if dir {
                v.push(
                    item("m-board-new", "ここに新しいホワイトボードを作る").on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.open_board(p5.clone(), true, cx)
                        }),
                    ),
                );
            }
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
                menu_panel(px(360.))
                    .absolute()
                    .left(at.x)
                    .top(at.y)
                    .child(menu_title(title).truncate())
                    .children(items),
            )
            .into_any_element(),
        )
    }
}

/// Markdown の 1 まとまりを描く（文字は `sel` に登録して選べるようにする）。
/// 今のテーマが暗いか（地の色の明るさで決める）。
fn theme_is_dark() -> bool {
    let c = theme::card();
    0.299 * c.r + 0.587 * c.g + 0.114 * c.b < 0.5
}

/// 描いた図を、地の色の付いた枠に置く（押すと原寸の窓で開く）。
fn figure_box(
    id: impl Into<gpui::ElementId>,
    name: String,
    fig: &crate::ui::diagram::Figure,
    bg: gpui::Rgba,
) -> AnyElement {
    let f = fig.clone();
    div()
        .id(id)
        .cursor_pointer()
        // 押しても文字の選択を始めない
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, _, cx| crate::ui::image_view::open_figure(name.clone(), f.clone(), cx))
        .p_2()
        .rounded_md()
        .bg(bg)
        .border_1()
        .border_color(theme::border())
        .max_w_full()
        .child(crate::ui::diagram::view(fig, PREVIEW_IMG_MAX_H))
        .child(
            div()
                .pt_1()
                .text_xs()
                .text_color(theme::muted())
                .child("押すと原寸で開きます"),
        )
        .into_any_element()
}

/// 描けなかった図（印と理由、その下に元の文字）。
fn failed(what: &str, why: &str, source: AnyElement) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_xs()
                .text_color(theme::warn())
                .child(format!("⚠ {what}を描けませんでした: {why}")),
        )
        .child(source)
        .into_any_element()
}

/// プレビューの 1 つのまとまりを描くときに使うもの（文字の選択の鍵・`<details>` の開閉）。
struct View<'a, 'c> {
    sel: &'a Selection,
    sep: &'static str,
    /// まとまりの番号（選択の鍵の 1 つ目）
    bi: usize,
    /// 選択の鍵の 2 つ目（入れ子の中も通しで数える）
    sub: u32,
    /// まとまりの中の何番目の `<details>` か（閉じて描かない中身の分も数える）
    details: usize,
    /// 開閉を切り替えた `<details>`（まとまりの番号と、その中の何番目か）
    toggled: &'a [(usize, usize)],
    cx: &'a Context<'c, Explorer>,
}

impl<'a, 'c> View<'a, 'c> {
    fn new(
        sel: &'a Selection,
        bi: usize,
        toggled: &'a [(usize, usize)],
        cx: &'a Context<'c, Explorer>,
    ) -> Self {
        View {
            sel,
            sep: "\n",
            bi,
            sub: 0,
            details: 0,
            toggled,
            cx,
        }
    }

    fn next(&mut self) -> Key {
        let k = (self.bi as i64, self.sub);
        self.sub += 1;
        k
    }
}

/// 入れ子のまとまり（Alerts・`<details>` の中身）を縦に並べる。
fn blocks_view(v: &mut View, body: &[Block]) -> gpui::Div {
    let mut col = div().flex().flex_col().gap_1().min_w_0();
    for b in body {
        col = col.child(block_view(v, b));
    }
    col
}

/// テーマの色に透明度を付ける（色の値は theme から取る）。
fn tint(c: gpui::Rgba, a: f32) -> gpui::Rgba {
    gpui::Rgba { a, ..c }
}

/// プレビューの本文のフォント（Mac はヒラギノ角ゴシック、無ければ Noto Sans JP、どちらも無ければ OS の既定）。
fn doc_font(cx: &App) -> SharedString {
    static FONT: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
    FONT.get_or_init(|| {
        let names = cx.text_system().all_font_names();
        DOC_FONTS
            .iter()
            .copied()
            .find(|f| names.iter().any(|n| n == f))
            .unwrap_or(".SystemUIFont")
    })
    .to_string()
    .into()
}

/// 本文のフォントの候補（先にあるものほど優先）。
const DOC_FONTS: &[&str] = &["Hiragino Sans", "Noto Sans JP", "Noto Sans CJK JP"];

/// 本文の文字の大きさと行の高さ（px）。
const DOC_TEXT: (f32, f32) = (15., 26.);
/// コードの文字の大きさと行の高さ（px）。
const DOC_CODE: (f32, f32) = (13., 20.);

/// 見出しの文字の大きさ（px）と、上の余白（px）。
fn heading_size(level: u8) -> (f32, f32) {
    match level {
        1 => (28., 8.),
        2 => (22., 20.),
        3 => (18., 14.),
        4 => (16., 10.),
        _ => (15., 8.),
    }
}

/// 表（見出しの行と中身の行）。列の幅は中身に合わせて詰め、左に寄せる。広い中身のときだけ横幅まで広げて折り返す。
fn table_view(v: &mut View, aligns: &[Align], header: &[Rich], rows: &[Vec<Rich>]) -> AnyElement {
    let sel = v.sel;
    let n = std::iter::once(header.len())
        .chain(rows.iter().map(Vec::len))
        .max()
        .unwrap_or(1)
        .max(1);
    let line = theme::border();
    let mut g = div()
        .grid()
        .grid_cols_max_content(n as u16)
        .min_w_0()
        .max_w_full()
        .border_1()
        .border_color(line)
        .rounded_lg()
        .overflow_hidden();
    for (ri, row) in std::iter::once(header)
        .chain(rows.iter().map(Vec::as_slice))
        .enumerate()
    {
        for ci in 0..n {
            let align = aligns.get(ci).copied().unwrap_or(Align::Left);
            let mut cell = div()
                .min_w_0()
                .px_3()
                .py(px(5.))
                .when(ri > 0, |d| d.border_t_1().border_color(line))
                .text_align(match align {
                    Align::Left => gpui::TextAlign::Left,
                    Align::Center => gpui::TextAlign::Center,
                    Align::Right => gpui::TextAlign::Right,
                });
            cell = if ri == 0 {
                cell.font_weight(FontWeight::BOLD).bg(theme::card())
            } else if ri % 2 == 0 {
                // 偶数の行に薄い縞
                cell.bg(theme::panel())
            } else {
                cell
            };
            if let Some(c) = row.get(ci) {
                let csep = if ci > 0 { "\t" } else { "\n" };
                cell = cell.child(sel.text(v.next(), c, csep, ""));
            }
            g = g.child(cell);
        }
    }
    div().flex().child(g).into_any_element()
}

/// frontmatter（既定は閉じた折りたたみ。開くと「キー | 値」の表）。
fn frontmatter_view(v: &mut View, items: &[(String, String)], open: bool) -> AnyElement {
    let head = div()
        .id("xp-frontmatter")
        .flex()
        .items_center()
        .gap_1()
        .px_2()
        .py(px(2.))
        .rounded_md()
        .text_size(px(13.))
        .text_color(theme::dim())
        .cursor_pointer()
        .hover(|d| d.bg(theme::card()).text_color(theme::accent()))
        // 押しても文字の選択を始めない
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(v.cx.listener(|this, _, _, cx| {
            this.frontmatter_open = !this.frontmatter_open;
            cx.notify();
        }))
        .child(div().flex_shrink_0().child(if open { "▼" } else { "▶" }))
        .child(format!("メタデータ（frontmatter・{} 項目）", items.len()));
    let mut d = div()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().flex().child(head));
    if open {
        let rows: Vec<Vec<Rich>> = items
            .iter()
            .map(|(k, val)| vec![Rich::plain(k), Rich::plain(val)])
            .collect();
        d = d.child(
            div()
                .text_size(px(13.))
                .line_height(px(20.))
                .child(table_view(
                    v,
                    &[Align::Left, Align::Left],
                    &[Rich::plain("キー"), Rich::plain("値")],
                    &rows,
                )),
        );
    }
    d.into_any_element()
}

fn block_view(v: &mut View, b: &Block) -> AnyElement {
    let sel = v.sel;
    let sep = v.sep;
    match b {
        Block::Heading(level, r) => {
            let (size, top) = heading_size(*level);
            let accent = theme::accent();
            div()
                .mt(px(top))
                .font_weight(FontWeight::BOLD)
                .text_size(px(size))
                .line_height(px((size * 1.4).round()))
                // 見出し 1・2 は左に色の帯、見出し 3 は色の文字
                .map(|d| match *level {
                    1 => d.pl_3().border_l(px(5.)).border_color(accent),
                    2 => d.pl_3().border_l(px(3.)).border_color(tint(accent, 0.6)),
                    3 => d.text_color(accent),
                    _ => d,
                })
                .child(sel.text(v.next(), r, sep, ""))
                .into_any_element()
        }
        Block::Para(r) => div()
            .child(sel.text(v.next(), r, sep, ""))
            .into_any_element(),
        Block::Item {
            depth,
            marker,
            body,
        } => div()
            .flex()
            .gap(px(6.))
            .pl(px(4. + *depth as f32 * 20.))
            .child(
                div()
                    .flex_shrink_0()
                    .min_w(px(12.))
                    // ヒラギノの「•」「☑」は小さいので、印だけ OS の既定のフォントで描く
                    .font_family(".SystemUIFont")
                    .text_color(theme::accent())
                    .child(marker.clone()),
            )
            .child(div().flex_1().min_w_0().child(sel.text(
                v.next(),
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
                .rounded_lg()
                .bg(theme::card())
                .border_1()
                .border_color(theme::border())
                .when(!lang.is_empty(), |d| {
                    d.child(
                        div()
                            .px_3()
                            .pt_1()
                            .text_xs()
                            .text_color(theme::muted())
                            .child(lang.clone()),
                    )
                })
                .child(
                    div()
                        .px_3()
                        .pb_2()
                        .pt(px(if lang.is_empty() { 8. } else { 2. }))
                        .font_family(theme::mono())
                        .text_size(px(DOC_CODE.0))
                        .line_height(px(DOC_CODE.1))
                        .child(sel.text(v.next(), &rich, sep, "")),
                )
                .into_any_element()
        }
        Block::Quote(r) => div()
            .px_3()
            .py_2()
            .rounded_lg()
            .bg(theme::panel())
            .border_1()
            .border_color(theme::border())
            .text_color(theme::dim())
            .child(sel.text(v.next(), r, sep, ""))
            .into_any_element(),
        Block::Table {
            aligns,
            header,
            rows,
        } => table_view(v, aligns, header, rows),
        Block::Rule => div()
            .my_2()
            .h(px(1.))
            .bg(theme::border())
            .into_any_element(),
        Block::Alert { kind, body } => {
            let c = kind.color();
            div()
                .flex()
                .flex_col()
                .gap_1()
                .pl_2()
                .py_1()
                .border_l(px(3.))
                .border_color(c)
                .child(
                    div()
                        .flex()
                        .gap_1()
                        .text_color(c)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(div().flex_shrink_0().child(kind.icon()))
                        .child(div().min_w_0().child(kind.title())),
                )
                .child(blocks_view(v, body))
                .into_any_element()
        }
        Block::Details {
            open,
            summary,
            body,
        } => {
            let id = (v.bi, v.details);
            v.details += 1;
            let shown = *open != v.toggled.contains(&id);
            let head = div()
                .id(SharedString::from(format!("xp-details-{}-{}", id.0, id.1)))
                .flex()
                .gap_1()
                .cursor_pointer()
                .hover(|d| d.text_color(theme::accent()))
                // 押しても文字の選択を始めない
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(v.cx.listener(move |this, _, _, cx| {
                    this.toggle_details(id);
                    cx.notify();
                }))
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(theme::dim())
                        .child(if shown { "▼" } else { "▶" }),
                )
                .child(div().flex_1().min_w_0().child(summary.text.clone()));
            let mut d = div().flex().flex_col().gap_1().child(head);
            if shown {
                d = d.child(blocks_view(v, body).pl_4());
            } else {
                // 描かない中身の <details> も数え、後ろの開閉の番号を変えない
                v.details += markdown::count_details(body);
            }
            d.into_any_element()
        }
        Block::Footnotes(notes) => {
            let mut col = div()
                .mt_2()
                .pt_1()
                .flex()
                .flex_col()
                .gap(px(2.))
                .border_t_1()
                .border_color(theme::border())
                .text_size(px(12.))
                .text_color(theme::dim());
            for (n, body) in notes {
                let label = format!("{n}.");
                col = col.child(
                    div()
                        .flex()
                        .gap_1()
                        .child(div().flex_shrink_0().child(label.clone()))
                        .child(div().flex_1().min_w_0().child(sel.text(
                            v.next(),
                            body,
                            sep,
                            &format!("{label} "),
                        ))),
                );
            }
            col.into_any_element()
        }
    }
}

impl Render for Explorer {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(a) = self.pending_anchor.take()
            && !self.scroll_to_anchor(&a)
        {
            self.flash(format!("見出しが見つかりません: #{a}"));
        }
        let rows = self.tree(cx);
        let mode = self.shown_mode();
        let is_md = self.is_markdown();
        let body: Vec<AnyElement> = match (&self.content, mode) {
            (Content::Image(p), _) => {
                vec![crate::ui::image_view::thumb("xp-image", p, "", IMAGE_MAX_H)]
            }
            (Content::Text { .. }, Mode::Preview) => self.preview_rows(cx),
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
        let flash = self.flash.current(Duration::from_secs(4));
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
                d.font_family(doc_font(cx))
                    .text_size(px(DOC_TEXT.0))
                    .line_height(px(DOC_TEXT.1))
                    .px_8()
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
                    // 高さの決まった 1 行なので、長いパス・案内は … で切る（右の「読み直す」を押し出さない）
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(theme::dim())
                            .child(short_path(&self.root.display().to_string())),
                    )
                    .when_some(self.snap.as_ref(), |d, s| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .text_xs()
                                .px_2()
                                .py(px(2.))
                                .rounded_md()
                                .bg(theme::card_selected())
                                .child(format!(
                                    "ブランチ {} の {}（読むだけ）",
                                    s.branch,
                                    s.short()
                                )),
                        )
                    })
                    .when_some(self.head_moved.clone(), |d, h| {
                        d.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(theme::warn())
                                .child(format!("ブランチが進みました（新しい先頭 {h}）")),
                        )
                    })
                    .when(self.following, |d| {
                        d.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(theme::dim())
                                .child("Project の「Explorer」で開く場所が切り替わります"),
                        )
                    })
                    .when_some(self.owner.as_ref().and_then(|o| o.epic), |d, id| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(theme::dim())
                                .child(format!("Epic #{id} の worktree")),
                        )
                    })
                    .child(div().flex_1())
                    .map(|d| {
                        if self.snap.is_some() {
                            d.child(
                                small_button(
                                    "reopen-head",
                                    "新しい先頭で開き直す",
                                    self.head_moved.is_some(),
                                )
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.reopen_head(window, cx)),
                                ),
                            )
                        } else {
                            d.child(
                                small_button("reload", "読み直す", false)
                                    .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
                            )
                        }
                    }),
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
            .when_some(flash, |d, f| d.child(toast(f, px(16.))))
            .children(menu)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fs_image(p: &Path) -> Option<PathBuf> {
        p.is_file().then(|| p.to_path_buf())
    }

    /// コミットを読むときも、Markdown の相対リンク・画像は同じコミットの中から解決し、根の外は拒む。
    #[test]
    fn preview_resolves_images_inside_the_commit() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("r");
        std::fs::create_dir_all(repo.join("docs/img")).unwrap();
        let git = |args: &[&str]| {
            let ok = std::process::Command::new("git")
                .args(["-c", "commit.gpgsign=false", "-C"])
                .arg(&repo)
                .args(args)
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@example.com")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@example.com")
                .status()
                .unwrap()
                .success();
            assert!(ok, "{args:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("docs/img/a.png"), b"png-in-commit").unwrap();
        std::fs::write(repo.join("docs/b.md"), "# b\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "a"]);
        // 手元にだけあるファイルは、コミットの中には無い
        std::fs::write(repo.join("docs/img/local.png"), b"local").unwrap();
        let s = Snapshot::open(&repo, "main").unwrap();
        let cache = tmp.path().join("cache");
        let image = |p: &Path| doc::snap_image(&s, &repo, p, &cache);
        let src = "![a](img/a.png)\n\n![l](img/local.png)\n\n![o](../../outside.png)\n";
        let doc = build_doc(src, &repo.join("docs/a.md"), &repo, &image);
        let imgs: Vec<&ImgSrc> = doc
            .iter()
            .filter_map(|(d, _)| match d {
                DocItem::Images(v) => Some(&v[0].1),
                _ => None,
            })
            .collect();
        let ImgSrc::Local(p) = imgs[0] else {
            panic!("{imgs:?}")
        };
        assert!(p.starts_with(&cache));
        assert_eq!(std::fs::read(p).unwrap(), b"png-in-commit");
        assert_eq!(imgs[1], &ImgSrc::Missing("img/local.png".into()));
        assert_eq!(imgs[2], &ImgSrc::Missing("../../outside.png".into()));
        // リンク先: 根の外は None、中はコミットの木で有無を決める
        let a = repo.join("docs/a.md");
        assert_eq!(resolve_local(&repo, &a, "../../x.md"), None);
        let b = resolve_local(&repo, &a, "b.md").unwrap();
        assert!(s.node(&s.rel_of(&repo, &b).unwrap()).is_some());
        let l = resolve_local(&repo, &a, "img/local.png").unwrap();
        assert_eq!(s.node(&s.rel_of(&repo, &l).unwrap()), None);
        // 一覧もコミットの木から（手元にだけある local.png は出ない）
        let mut out = vec![];
        let img_dir = repo.join("docs/img");
        git_walk(&s, &repo, &repo, 0, &[repo.join("docs"), img_dir], &mut out);
        let names: Vec<String> = out.iter().map(|e| rel_path(&repo, &e.path)).collect();
        assert_eq!(
            names,
            vec!["docs", "docs/img", "docs/img/a.png", "docs/b.md"]
        );
    }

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
        let doc = build_doc(src, &root.join("docs/a.md"), root, &fs_image);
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

    #[test]
    fn preview_picks_mermaid_and_inline_svg() {
        let root = Path::new("/r");
        let src = "```mermaid\ngraph TD; A-->B\n```\n\n<svg width=\"1\" height=\"1\">\n<rect/>\n\n</svg>\n\n本文\n\n<svg 閉じない\n\n終わり";
        let doc = build_doc(src, &root.join("a.md"), root, &fs_image);
        assert!(matches!(doc[0].0, DocItem::Mermaid(_)));
        // 空行をはさんでも </svg> までを 1 つにする
        let DocItem::Svg(t) = &doc[1].0 else {
            panic!("SVG")
        };
        assert!(t.ends_with("</svg>"));
        assert_eq!(doc[1].1, 4..8);
        assert!(matches!(doc[2].0, DocItem::Block(Block::Para(_))));
        // 閉じていない <svg> はふつうの段落のまま
        assert!(matches!(doc[3].0, DocItem::Block(Block::Para(_))));
        assert_eq!(doc.len(), 5);
    }

    #[test]
    fn preview_folds_frontmatter() {
        let root = Path::new("/r");
        let src = "---\ntitle: 架空\ntags: [a, b]\n---\n# 見出し\n\n本文\n";
        let doc = build_doc(src, &root.join("a.md"), root, &fs_image);
        let DocItem::Frontmatter(items) = &doc[0].0 else {
            panic!("frontmatter")
        };
        assert_eq!(items.len(), 2);
        assert_eq!(items[1], ("tags".to_string(), "[a, b]".to_string()));
        assert_eq!(doc[0].1, 0..4);
        // 後ろのまとまりの行の範囲は元の文字のまま
        assert!(matches!(doc[1].0, DocItem::Block(Block::Heading(1, _))));
        assert_eq!(doc[1].1, 4..5);
        assert_eq!(doc[2].1, 6..7);
        assert_eq!(doc.len(), 3);
    }
}

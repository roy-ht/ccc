//! Explorer: エージェントの成果物を確かめるための、別ウィンドウのファイル閲覧。
//! 左にフォルダの一覧、右に選んだファイルの中身（テキストのみ、先頭 2,000 行まで）。

use super::{short_path, theme};
use gpui::{
    AnyElement, App, Bounds, Context, FontWeight, SharedString, Window, WindowBounds,
    WindowOptions, div, prelude::*, px, rgb, size,
};
use std::path::{Path, PathBuf};

const MAX_PREVIEW_BYTES: u64 = 2 * 1024 * 1024;
const MAX_LINES: usize = 2000;
const HIDDEN: &[&str] = &[".git", "target", "node_modules", ".DS_Store"];

pub fn open(root: String, color: u32, cx: &mut App) {
    open_at(root, None, color, cx)
}

/// `file` を選んだ状態で開く（`root` の中なら、そこまでのフォルダを開いておく）。
pub fn open_at(root: String, file: Option<PathBuf>, color: u32, cx: &mut App) {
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
            cx.new(|_| {
                let mut e = Explorer::new(PathBuf::from(root), color);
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

pub struct Explorer {
    root: PathBuf,
    color: u32,
    expanded: Vec<PathBuf>,
    entries: Vec<Entry>,
    selected: Option<PathBuf>,
    preview: Vec<String>,
    note: Option<String>,
}

impl Explorer {
    fn new(root: PathBuf, color: u32) -> Self {
        let mut e = Explorer {
            expanded: vec![root.clone()],
            root,
            color,
            entries: vec![],
            selected: None,
            preview: vec![],
            note: None,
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
        self.preview.clear();
        self.note = None;
        match std::fs::metadata(path) {
            Ok(m) if m.len() > MAX_PREVIEW_BYTES => {
                self.note = Some(format!(
                    "大きすぎるため表示しません（{} KB）",
                    m.len() / 1024
                ))
            }
            Ok(_) => match std::fs::read(path) {
                Ok(bytes) => match String::from_utf8(bytes) {
                    Ok(s) => {
                        let total = s.lines().count();
                        self.preview = s
                            .lines()
                            .take(MAX_LINES)
                            .map(|l| l.replace('\t', "    "))
                            .collect();
                        if total > MAX_LINES {
                            self.note = Some(format!(
                                "先頭 {MAX_LINES} 行を表示しています（全 {total} 行）"
                            ));
                        }
                    }
                    Err(_) => self.note = Some("テキストではないため表示しません".into()),
                },
                Err(e) => self.note = Some(e.to_string()),
            },
            Err(e) => self.note = Some(e.to_string()),
        }
    }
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

impl Render for Explorer {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows: Vec<AnyElement> = self
            .entries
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
                let path = e.path.clone();
                let dir = e.dir;
                div()
                    .id(("entry", i))
                    .pl(px(8. + 14. * e.depth as f32))
                    .pr_2()
                    .py(px(2.))
                    .rounded_sm()
                    .cursor_pointer()
                    .whitespace_nowrap()
                    .when(selected, |d| d.bg(theme::card_selected()))
                    .hover(|d| d.bg(theme::card_hover()))
                    .text_color(if e.dir { theme::text() } else { theme::dim() })
                    .child(format!("{icon}{name}"))
                    .on_click(cx.listener(move |this, _, _, cx| this.click(path.clone(), dir, cx)))
                    .into_any_element()
            })
            .collect();
        let lines: Vec<AnyElement> = self
            .preview
            .iter()
            .enumerate()
            .map(|(i, l)| {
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
                    .child(div().child(l.clone()))
                    .into_any_element()
            })
            .collect();
        let title = self
            .selected
            .as_ref()
            .map(|p| short_path(&p.display().to_string()))
            .unwrap_or_else(|| "ファイルを選んでください".into());
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme::bg())
            .text_color(theme::text())
            .text_size(px(13.))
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
                    .child(div().flex_1())
                    .child(
                        div()
                            .id("reload")
                            .px_2()
                            .py(px(3.))
                            .rounded_md()
                            .text_xs()
                            .border_1()
                            .border_color(theme::border())
                            .cursor_pointer()
                            .child("読み直す")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.rebuild();
                                if let Some(p) = this.selected.clone() {
                                    this.load(&p);
                                }
                                cx.notify();
                            })),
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
                                    .px_3()
                                    .py_2()
                                    .text_xs()
                                    .text_color(theme::dim())
                                    .child(SharedString::from(title)),
                            )
                            .when_some(self.note.clone(), |d, n| {
                                d.child(div().px_3().text_xs().text_color(theme::warn()).child(n))
                            })
                            .child(
                                div()
                                    .id("preview")
                                    .flex_1()
                                    .min_h_0()
                                    .p_3()
                                    .overflow_scroll()
                                    .font_family(theme::mono())
                                    .text_size(px(12.))
                                    .line_height(px(17.))
                                    .children(lines),
                            ),
                    ),
            )
    }
}

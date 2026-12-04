//! 設定ウィンドウの「PATH に追加するディレクトリ」（設定ファイルの `extra_path`。ccc2 全体で 1 つ）。
//!
//! ```text
//! ┌ PATH に追加するディレクトリ（すべてのアカウントで共通）                          ┐
//! │ 説明（前に置く・いつ効くか）                                                │
//! │ 1 ~/tools/bin  /Users/user/tools/bin            [↑] [↓] [編集] [削除]    │
//! │ 2 /opt/x/bin   見つかりません                    [↑] [↓] [編集] [削除]    │
//! │ [ディレクトリ（例: ~/.local/bin）                 ] [追加]                  │
//! └───────────────────────────────────────────────────────────────────┘
//! ```
//! 変えるたびに設定ファイルへ保存し、ccc2 が走らせる git の PATH を今の設定にする（search_path.rs）。

use super::components::{button, section_title};
use super::text_input::{Submitted, TextInput, input};
use super::theme;
use crate::config::{Config, expand_home};
use gpui::{AnyElement, Context, Entity, Subscription, Window, div, prelude::*};

pub struct PathEditor {
    dirs: Vec<String>,
    /// 直している行
    editing: Option<usize>,
    note: Option<(bool, String)>,
    new_dir: Entity<TextInput>,
    edit_dir: Entity<TextInput>,
    _subs: Vec<Subscription>,
}

/// 一覧への操作（描画から切り離してテストする）。
#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    Add(String),
    Edit(usize, String),
    Remove(usize),
    /// 上（-1）・下（+1）へ動かす
    Move(usize, isize),
}

/// 操作した後の一覧。受け付けられなければ理由。ディレクトリが無くても受け付ける（後で作ることがあるため）。
pub fn apply(dirs: &[String], op: &Op) -> Result<Vec<String>, String> {
    let mut v = dirs.to_vec();
    let check = |d: &str, skip: Option<usize>| -> Result<String, String> {
        let d = d.trim();
        if d.is_empty() {
            return Err("ディレクトリを入れてください".into());
        }
        if d.contains(':') {
            return Err("PATH に「:」を含むディレクトリは書けません".into());
        }
        if !d.starts_with('/') && !d.starts_with('~') {
            return Err("/ か ~ で始まるディレクトリを書いてください".into());
        }
        let same = |o: &str| expand_home(o.trim()) == expand_home(d);
        if v.iter()
            .enumerate()
            .any(|(i, o)| Some(i) != skip && same(o))
        {
            return Err(format!("{d} は追加済みです"));
        }
        Ok(d.to_string())
    };
    match op {
        Op::Add(d) => {
            let d = check(d, None)?;
            v.push(d);
        }
        Op::Edit(i, d) => {
            let d = check(d, Some(*i))?;
            *v.get_mut(*i).ok_or("その行はもうありません")? = d;
        }
        Op::Remove(i) => {
            if *i >= v.len() {
                return Err("その行はもうありません".into());
            }
            v.remove(*i);
        }
        Op::Move(i, by) => {
            let j = i.checked_add_signed(*by).filter(|j| *j < v.len());
            match j {
                Some(j) if *i < v.len() => v.swap(*i, j),
                _ => return Ok(v),
            }
        }
    }
    Ok(v)
}

impl PathEditor {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let new_dir = input(cx, "ディレクトリ（例: ~/.local/bin。Enter で追加）");
        let edit_dir = input(cx, "ディレクトリ（Enter で保存）");
        let subs = vec![
            cx.subscribe(&new_dir, |this, _, ev: &Submitted, cx| {
                this.run(Op::Add(ev.0.clone()), cx)
            }),
            cx.subscribe(&edit_dir, |this, _, ev: &Submitted, cx| {
                this.save_edit(Some(ev.0.clone()), cx)
            }),
        ];
        PathEditor {
            dirs: Config::load().map(|c| c.extra_path).unwrap_or_default(),
            editing: None,
            note: None,
            new_dir,
            edit_dir,
            _subs: subs,
        }
    }

    /// 操作して保存する（設定ファイルを読み直したものに対して行い、ほかの画面の変更を消さない）。
    fn run(&mut self, op: Op, cx: &mut Context<Self>) {
        let mut result = Ok(());
        let saved = Config::update(|c| match apply(&c.extra_path, &op) {
            Ok(v) => c.extra_path = v,
            Err(e) => result = Err(e),
        });
        match (saved, result) {
            (Ok(c), Ok(())) => {
                self.dirs = c.extra_path;
                crate::search_path::refresh();
                // 行の番号が変わりうるので、直している欄は閉じる
                self.editing = None;
                if let Op::Add(_) = &op {
                    self.new_dir.update(cx, |i, cx| i.clear(cx));
                }
                let what = match op {
                    Op::Add(_) => "追加しました",
                    Op::Edit(..) => "編集しました",
                    Op::Remove(_) => "削除しました",
                    Op::Move(..) => "並べ替えました",
                };
                self.note = Some((
                    true,
                    format!("{what}（次に起動するエージェントから効きます）"),
                ));
            }
            (_, Err(e)) => self.note = Some((false, e)),
            (Err(e), _) => self.note = Some((false, format!("設定を保存できません: {e}"))),
        }
        cx.notify();
    }

    fn start_edit(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(d) = self.dirs.get(i).cloned() else {
            return;
        };
        self.editing = Some(i);
        self.edit_dir.update(cx, |t, cx| t.set_text(&d, cx));
        cx.notify();
    }

    fn save_edit(&mut self, text: Option<String>, cx: &mut Context<Self>) {
        let Some(i) = self.editing else {
            return;
        };
        let text = text.unwrap_or_else(|| self.edit_dir.read(cx).text());
        self.run(Op::Edit(i, text), cx);
    }

    /// 開発・画面確認用（`settings-path <命令>`）: `add <dir>` / `edit <n> [<dir>]` / `del <n>` / `up <n>` / `down <n>`。
    /// `<n>` は画面の行の番号（1 から）。`edit <n>` だけなら直す欄を開く。
    pub fn dev_command(&mut self, line: &str, cx: &mut Context<Self>) {
        let (cmd, rest) = line.split_once(' ').unwrap_or((line, ""));
        let (n, arg) = rest.split_once(' ').unwrap_or((rest, ""));
        let idx = n
            .trim()
            .parse::<usize>()
            .ok()
            .and_then(|n| n.checked_sub(1));
        match (cmd, idx) {
            ("add", _) => self.run(Op::Add(rest.to_string()), cx),
            ("edit", Some(i)) if arg.is_empty() => self.start_edit(i, cx),
            ("edit", Some(i)) => self.run(Op::Edit(i, arg.to_string()), cx),
            ("del", Some(i)) => self.run(Op::Remove(i), cx),
            ("up", Some(i)) => self.run(Op::Move(i, -1), cx),
            ("down", Some(i)) => self.run(Op::Move(i, 1), cx),
            _ => eprintln!("ccc2: unknown path command: {line}"),
        }
        cx.notify();
    }

    fn row(&self, i: usize, d: &str, cx: &mut Context<Self>) -> AnyElement {
        let last = i + 1 == self.dirs.len();
        if self.editing == Some(i) {
            return div()
                .flex()
                .items_start()
                .gap_2()
                .child(div().flex_1().child(self.edit_dir.clone()))
                .child(button(
                    &format!("path-save-{i}"),
                    "保存",
                    theme::accent(),
                    cx.listener(|this, _, _, cx| this.save_edit(None, cx)),
                ))
                .child(button(
                    &format!("path-cancel-{i}"),
                    "キャンセル",
                    theme::dim(),
                    cx.listener(|this, _, _, cx| {
                        this.editing = None;
                        cx.notify();
                    }),
                ))
                .into_any_element();
        }
        let full = expand_home(d.trim());
        let found = full.is_dir();
        // `~` を展開した場所（書いたものと違うときだけ）と、無いときの印
        let (info, color) = if !found {
            ("見つかりません".to_string(), theme::danger())
        } else if full.display().to_string() != d.trim() {
            (full.display().to_string(), theme::dim())
        } else {
            (String::new(), theme::dim())
        };
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(theme::card())
            .child(
                div()
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(theme::muted())
                    .child(format!("{}", i + 1)),
            )
            // 長いパスも行の幅の中で折り返し、右のボタンを押し出さない
            .child(
                div()
                    .min_w_0()
                    .font_family(theme::mono())
                    .child(d.to_string()),
            )
            .child(div().min_w_0().text_xs().text_color(color).child(info))
            .child(div().flex_1())
            .when(i > 0, |r| {
                r.child(button(
                    &format!("path-up-{i}"),
                    "↑",
                    theme::dim(),
                    cx.listener(move |this, _, _, cx| this.run(Op::Move(i, -1), cx)),
                ))
            })
            .when(!last, |r| {
                r.child(button(
                    &format!("path-down-{i}"),
                    "↓",
                    theme::dim(),
                    cx.listener(move |this, _, _, cx| this.run(Op::Move(i, 1), cx)),
                ))
            })
            .child(button(
                &format!("path-edit-{i}"),
                "編集",
                theme::dim(),
                cx.listener(move |this, _, _, cx| this.start_edit(i, cx)),
            ))
            .child(button(
                &format!("path-del-{i}"),
                "削除",
                theme::danger(),
                cx.listener(move |this, _, _, cx| this.run(Op::Remove(i), cx)),
            ))
            .into_any_element()
    }
}

impl Render for PathEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut rows = div().flex().flex_col().gap_1();
        if self.dirs.is_empty() {
            rows = rows.child(
                div()
                    .text_xs()
                    .text_color(theme::muted())
                    .child("まだありません"),
            );
        }
        for (i, d) in self.dirs.clone().iter().enumerate() {
            rows = rows.child(self.row(i, d, cx));
        }
        let hint = |s: &str| {
            div()
                .text_xs()
                .text_color(theme::dim())
                .child(s.to_string())
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_title("PATH に追加するディレクトリ"))
            .child(hint(
                "Main session・Epic Agent とその中で走るコマンド、ccc2 が走らせる git などが、ここのコマンドを見つけられるようにします。取り込んだ PATH の前に上から順に置きます（同じ名前のコマンドはこちらが使われます）。",
            ))
            .child(hint(
                "いつ効くか: エージェントは次に起動するものから（動いているものは起動し直すと効く）。ccc2 が走らせる git はすぐ。実行基盤の起動し直しは要りません。",
            ))
            .when_some(self.note.clone(), |d, (ok, s)| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(if ok { theme::ok() } else { theme::danger() })
                        .child(s),
                )
            })
            .child(rows)
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .child(div().flex_1().child(self.new_dir.clone()))
                    .child(button(
                        "path-add",
                        "追加",
                        theme::accent(),
                        cx.listener(|this, _, _, cx| {
                            let d = this.new_dir.read(cx).text();
                            this.run(Op::Add(d), cx)
                        }),
                    )),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn add_edit_remove_and_reorder() {
        let l = apply(&[], &Op::Add(" ~/bin ".into())).unwrap();
        assert_eq!(l, v(&["~/bin"]));
        // 無いディレクトリも受け付ける（画面で印を付けるだけ）
        let l = apply(&l, &Op::Add("/no/such/dir".into())).unwrap();
        assert_eq!(l, v(&["~/bin", "/no/such/dir"]));
        let l = apply(&l, &Op::Move(1, -1)).unwrap();
        assert_eq!(l, v(&["/no/such/dir", "~/bin"]));
        // 端から外へは動かさない
        assert_eq!(apply(&l, &Op::Move(0, -1)).unwrap(), l);
        assert_eq!(apply(&l, &Op::Move(1, 1)).unwrap(), l);
        let l = apply(&l, &Op::Edit(0, "/opt/x/bin".into())).unwrap();
        assert_eq!(l, v(&["/opt/x/bin", "~/bin"]));
        // 同じ行を同じ値に直すのはよい
        assert_eq!(apply(&l, &Op::Edit(1, "~/bin".into())).unwrap(), l);
        let l = apply(&l, &Op::Remove(0)).unwrap();
        assert_eq!(l, v(&["~/bin"]));
        assert!(apply(&l, &Op::Remove(3)).is_err());
    }

    #[test]
    fn rejects_what_cannot_go_into_path() {
        let l = v(&["~/bin"]);
        assert!(apply(&l, &Op::Add("  ".into())).is_err());
        assert!(apply(&l, &Op::Add("/a:b".into())).is_err());
        assert!(apply(&l, &Op::Add("relative/bin".into())).is_err());
        // `~` を展開すると同じものは重複
        let same = crate::config::home().join("bin").display().to_string();
        assert!(
            apply(&l, &Op::Add(same.clone()))
                .unwrap_err()
                .contains("追加済み")
        );
        let l2 = apply(&l, &Op::Add("/x".into())).unwrap();
        assert!(apply(&l2, &Op::Edit(1, same)).is_err());
    }
}

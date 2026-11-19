//! Epic Agent から人間へのレビュー依頼（specs/ccc2/task-board.md 3.6）。
//!
//! - web: ブラウザで開くボタンと、手元のサービスに今つながるか
//! - ファイル: Explorer（ccc2 の中の閲覧）で見るボタンと、既定のアプリで開くボタン
//! - 結果: コメントを書いて「承認する」「直してほしい」。Epic Agent に届き、判断として記録に残る

use super::*;
use crate::ui::explorer::runnable;
use std::path::{Path, PathBuf};

/// 手元のサービスに、つながるかを確かめ直す間隔。
const PROBE_EVERY: Duration = Duration::from_secs(3);

impl BoardApp {
    /// レビュー依頼の欄。まだ答えていないものは目立たせ、答えたものは 1 行ずつ。
    pub(super) fn reviews_section(&self, e: &Epic, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.sel_reviews.is_empty() {
            return None;
        }
        let open: Vec<&Review> = self
            .sel_reviews
            .iter()
            .filter(|r| r.state == ReviewState::Requested)
            .collect();
        let mut d = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(self.sel_title(&format!("レビュー依頼（答えていないもの {}）", open.len())));
        for r in &open {
            d = d.child(self.open_review_card(e, r, cx));
        }
        if !open.is_empty() {
            d = d.child(div().flex().child(self.review_input.clone()));
        }
        for r in self
            .sel_reviews
            .iter()
            .filter(|r| r.state != ReviewState::Requested)
            .take(10)
        {
            let color = match r.state {
                ReviewState::Approved => theme::ok(),
                ReviewState::ChangesRequested => theme::danger(),
                _ => theme::dim(),
            };
            let who = match r.responded_by.as_deref() {
                Some("human") => "あなた",
                Some("main") => "Main 経由",
                _ => "",
            };
            d = d.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .child(
                        div()
                            .text_color(theme::muted())
                            .child(self.sel_text(format!("#{}", r.id))),
                    )
                    .child(chip(r.state.label(), color))
                    .child(
                        div()
                            .text_color(theme::dim())
                            .child(self.sel_cell(r.task_label())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(theme::dim())
                            .child(self.sel_cell(if r.response.is_empty() {
                                &r.note
                            } else {
                                &r.response
                            })),
                    )
                    .when(!who.is_empty(), |d| {
                        d.child(div().text_color(theme::muted()).child(self.sel_cell(who)))
                    })
                    .child(
                        div()
                            .text_color(theme::muted())
                            .child(self.sel_cell(ago(r.updated_at))),
                    ),
            );
        }
        Some(d.into_any_element())
    }

    fn open_review_card(&self, e: &Epic, r: &Review, cx: &mut Context<Self>) -> AnyElement {
        let id = r.id;
        let task = self
            .subtasks
            .get(&e.id)
            .and_then(|v| v.iter().find(|t| t.seq == r.task_seq))
            .map(|t| format!("Task {}「{}」", t.label(), t.title))
            .unwrap_or_else(|| format!("Task {}", r.task_label()));
        let mut targets = div().flex().flex_col().gap_1();
        match r.kind {
            ReviewKind::Web => {
                let url = r.url.clone().unwrap_or_default();
                let up = self.reachable.get(&url).map(|(_, ok)| *ok);
                let u = url.clone();
                targets = targets.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(theme::accent())
                                .child(self.sel_text(format!("🌐 {url}"))),
                        )
                        .children(up.map(|ok| {
                            div()
                                .text_xs()
                                .text_color(if ok { theme::ok() } else { theme::danger() })
                                .child(if ok {
                                    "● 動いています"
                                } else {
                                    "○ つながりません"
                                })
                        }))
                        .child(button(
                            &format!("review-{id}-browser"),
                            "ブラウザで開く",
                            theme::accent(),
                            cx.listener(move |this, _, _, _| this.open_review_url(&u)),
                        )),
                );
            }
            ReviewKind::Diff => {
                let range = format!(
                    "{} → {}",
                    ccc2_board::short_rev(r.base.as_deref().unwrap_or("")),
                    r.head
                        .as_deref()
                        .map(ccc2_board::short_rev)
                        .unwrap_or_else(|| "作業ディレクトリ".into())
                );
                for f in &r.files {
                    targets =
                        targets.child(div().truncate().text_color(theme::accent()).child(
                            self.sel_text(format!("± {}", display_path(f, e.effective_dir()))),
                        ));
                }
                targets = targets.child(
                    div()
                        .text_xs()
                        .text_color(theme::dim())
                        .child(self.sel_text(format!("比べる範囲: {range}"))),
                );
                targets = targets.child(div().flex().child(button(
                    &format!("review-{id}-diff"),
                    "Diff を見る（行ごとにコメント）",
                    theme::accent(),
                    cx.listener(move |this, _, _, cx| this.open_diff_review(id, cx)),
                )));
            }
            ReviewKind::Files => {
                for (i, f) in r.files.iter().enumerate() {
                    let exists = Path::new(f).exists();
                    let (v, o) = (f.clone(), f.clone());
                    let root = e.effective_dir().to_string();
                    targets = targets.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(if exists {
                                        theme::accent()
                                    } else {
                                        theme::dim()
                                    })
                                    .child(self.sel_text(format!(
                                        "📄 {}{}",
                                        display_path(f, e.effective_dir()),
                                        if exists {
                                            ""
                                        } else {
                                            "（見つかりません）"
                                        }
                                    ))),
                            )
                            .when(exists, |d| {
                                d.child(button(
                                    &format!("review-{id}-view-{i}"),
                                    "見る",
                                    theme::accent(),
                                    cx.listener(move |this, _, _, cx| {
                                        this.view_review_file(&root, &v, cx)
                                    }),
                                ))
                                .child(button(
                                    &format!("review-{id}-open-{i}"),
                                    "アプリで開く",
                                    theme::dim(),
                                    cx.listener(move |this, _, _, _| this.open_review_file(&o)),
                                ))
                            }),
                    );
                    // 画像はその場で見せる（押すと原寸の窓）
                    if exists && crate::ui::image_view::is_image_path(f) {
                        targets = targets.child(crate::ui::image_view::thumb(
                            format!("review-{id}-img-{i}"),
                            Path::new(f),
                            "",
                            crate::ui::image_view::THUMB_MAX_H,
                        ));
                    }
                }
            }
        }
        div()
            .id(SharedString::from(format!("review-{id}")))
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_color(theme::warn())
            .bg(theme::card())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .child(chip("レビュー待ち", theme::warn()))
                    .child(
                        div()
                            .text_color(theme::dim())
                            .child(self.sel_text(format!("#{id}"))),
                    )
                    .child(chip(r.kind.label(), theme::dim()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(self.sel_cell(task)),
                    )
                    .child(
                        div()
                            .text_color(theme::muted())
                            .child(self.sel_cell(ago(r.created_at))),
                    ),
            )
            .child(self.sel_text(&r.note))
            .child(targets)
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(button(
                        &format!("review-{id}-approve"),
                        "承認する",
                        theme::ok(),
                        cx.listener(move |this, _, _, cx| this.answer_review(id, true, cx)),
                    ))
                    .child(button(
                        &format!("review-{id}-changes"),
                        "直してほしい",
                        theme::danger(),
                        cx.listener(move |this, _, _, cx| this.answer_review(id, false, cx)),
                    )),
            )
            .into_any_element()
    }

    /// 人間がレビューの結果を返す（コメントは下の入力欄から）。
    pub(super) fn answer_review(&mut self, id: i64, approve: bool, cx: &mut Context<Self>) {
        let comment = self.review_input.read(cx).text();
        self.resolve_review_with(id, approve, comment, cx);
    }

    fn resolve_review_with(
        &mut self,
        id: i64,
        approve: bool,
        comment: String,
        cx: &mut Context<Self>,
    ) {
        match self.board.resolve_review(id, approve, &comment, "human") {
            Ok(_) => {
                self.review_input.update(cx, |i, cx| i.clear(cx));
                self.flash(format!(
                    "レビュー #{id} を{}、Epic Agent に届けます",
                    if approve { "承認し" } else { "差し戻し" }
                ));
            }
            Err(e) => {
                // 入力欄の文字は残す（Enter で消えた分は戻す）
                self.review_input
                    .update(cx, |i, cx| i.set_text(&comment, cx));
                self.flash(format!("返せませんでした: {e}"));
            }
        }
        self.reload();
        cx.notify();
    }

    /// Diff のレビューの窓を開く。
    pub(super) fn open_diff_review(&mut self, id: i64, cx: &mut Context<Self>) {
        let Ok(r) = self.board.get_review(id) else {
            self.flash(format!("レビュー #{id} が見つかりません"));
            return;
        };
        let Some(e) = self.epic(r.epic_id).cloned() else {
            return;
        };
        if e.machine.is_some() {
            self.flash("リモートの Epic の Diff はまだ見られません");
            return;
        }
        let task = self
            .subtasks
            .get(&e.id)
            .and_then(|v| v.iter().find(|t| t.seq == r.task_seq))
            .map(|t| format!("Task {}「{}」", t.label(), t.title))
            .unwrap_or_else(|| format!("Task {}", r.task_label()));
        crate::ui::diff_review::open(
            crate::ui::diff_review::Target {
                review: r,
                account: self.account.id.clone(),
                workdir: e.effective_dir().to_string(),
                task,
            },
            self.account.color,
            cx,
        );
    }

    /// Diff のレビューの窓から、人間の結果（判断・全体のコメント・行ごとのコメント）を返す。
    pub fn resolve_diff_review(
        &mut self,
        id: i64,
        approve: bool,
        comment: &str,
        lines: &[ccc2_board::LineComment],
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let res = self
            .board
            .resolve_review_with_lines(id, approve, comment, lines, "human")
            .map(|_| ())
            .map_err(|e| e.to_string());
        if res.is_ok() {
            self.flash(format!(
                "レビュー #{id} を{}、Epic Agent に届けます",
                if approve { "承認し" } else { "差し戻し" }
            ));
        }
        self.reload();
        cx.notify();
        res
    }

    /// コメント欄で Shift+Enter（送信）: 答えていない依頼が 1 件なら「直してほしい」として送る。
    pub(super) fn submit_review_comment(&mut self, text: String, cx: &mut Context<Self>) {
        let open: Vec<i64> = self
            .sel_reviews
            .iter()
            .filter(|r| r.state == ReviewState::Requested)
            .map(|r| r.id)
            .collect();
        if let [id] = open[..] {
            self.resolve_review_with(id, false, text, cx);
        } else {
            self.review_input.update(cx, |i, cx| i.set_text(&text, cx));
            self.flash("どの依頼への結果か、ボタンで選んでください");
            cx.notify();
        }
    }

    pub(super) fn open_review_url(&mut self, url: &str) {
        if !valid_review_url(url) {
            self.flash("http / https の URL だけを開きます");
            return;
        }
        match std::process::Command::new("open").arg(url).spawn() {
            Ok(_) => self.flash("ブラウザで開きました"),
            Err(e) => self.flash(format!("開けませんでした: {e}")),
        }
    }

    /// 既定のアプリで開く。プログラムとして動くもの・フォルダは、Finder で場所を示すだけにする。
    fn open_review_file(&mut self, file: &str) {
        let p = Path::new(file);
        if !p.exists() {
            self.flash("ファイルが見つかりません");
            return;
        }
        let reveal = runnable(p);
        let mut c = std::process::Command::new("open");
        if reveal {
            c.arg("-R");
        }
        match c.arg(p).spawn() {
            Ok(_) if reveal => {
                self.flash("動かせるファイル・フォルダなので、Finder で場所を示しました")
            }
            Ok(_) => self.flash("開きました"),
            Err(e) => self.flash(format!("開けませんでした: {e}")),
        }
    }

    /// Explorer（ccc2 の中の閲覧）で、ファイルを選んだ状態で開く。
    pub(super) fn view_review_file(&mut self, root: &str, file: &str, cx: &mut Context<Self>) {
        let f = PathBuf::from(file);
        let root = if f.starts_with(root) {
            root.to_string()
        } else {
            f.parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| "/".into())
        };
        let owner = self.explorer_owner(&root);
        super::super::explorer::open_at(root, Some(f), self.account.color, Some(owner), cx);
    }

    /// web の依頼のうち、手元（127.0.0.1 など）のサービスに今つながるかを確かめる。
    pub(super) fn probe_reviews(&mut self) {
        let urls: Vec<String> = self
            .open_reviews
            .values()
            .flatten()
            .filter_map(|r| r.url.clone())
            .collect();
        self.reachable.retain(|u, _| urls.contains(u));
        for u in urls {
            if self
                .reachable
                .get(&u)
                .is_some_and(|(at, _)| at.elapsed() < PROBE_EVERY)
            {
                continue;
            }
            if let Some(addr) = loopback_addr(&u) {
                let ok =
                    std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(150)).is_ok();
                self.reachable.insert(u, (Instant::now(), ok));
            }
        }
    }

    /// まだ答えていないレビュー依頼の数（Epic ごと）。
    pub(super) fn open_review_count(&self, epic_id: i64) -> usize {
        self.open_reviews.get(&epic_id).map_or(0, Vec::len)
    }
}

/// 作業ディレクトリの中なら相対パスで見せる。
fn display_path(f: &str, root: &str) -> String {
    Path::new(f)
        .strip_prefix(root)
        .ok()
        .filter(|r| !r.as_os_str().is_empty())
        .map(|r| r.to_string_lossy().into_owned())
        .unwrap_or_else(|| short_path(f))
}

/// 手元のサービスの URL なら、つなぐ先。手元でない URL は確かめない（時間がかかることがあるため）。
fn loopback_addr(url: &str) -> Option<std::net::SocketAddr> {
    let lower = url.to_ascii_lowercase();
    let (rest, port) = if let Some(r) = lower.strip_prefix("http://") {
        (r, 80)
    } else {
        (lower.strip_prefix("https://")?, 443)
    };
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit('@').next()?;
    let (host, port) = if let Some(h) = authority.strip_prefix('[') {
        let (h, p) = h.split_once(']')?;
        (
            h,
            p.strip_prefix(':').map_or(Some(port), |p| p.parse().ok())?,
        )
    } else {
        match authority.rsplit_once(':') {
            Some((h, p)) => (h, p.parse().ok()?),
            None => (authority, port),
        }
    };
    let ip: std::net::IpAddr = match host {
        "localhost" => std::net::Ipv4Addr::LOCALHOST.into(),
        h => h.parse().ok()?,
    };
    ip.is_loopback()
        .then(|| std::net::SocketAddr::new(ip, port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_loopback_urls_are_probed() {
        let a = |u: &str| loopback_addr(u).map(|a| a.to_string());
        assert_eq!(
            a("http://127.0.0.1:5173/x").as_deref(),
            Some("127.0.0.1:5173")
        );
        assert_eq!(a("http://localhost/").as_deref(), Some("127.0.0.1:80"));
        assert_eq!(a("https://[::1]:8443").as_deref(), Some("[::1]:8443"));
        assert_eq!(a("http://example.com:80/"), None);
        assert_eq!(a("http://10.0.0.1:80/"), None);
        assert_eq!(a("ftp://127.0.0.1/"), None);
    }

    #[test]
    fn runnable_files_are_only_revealed() {
        let dir = tempfile::tempdir().unwrap();
        let md = dir.path().join("a.md");
        std::fs::write(&md, "x").unwrap();
        assert!(!runnable(&md));
        let cmd = dir.path().join("a.command");
        std::fs::write(&cmd, "x").unwrap();
        assert!(runnable(&cmd));
        assert!(runnable(dir.path()));
        let sh = dir.path().join("run");
        std::fs::write(&sh, "x").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&sh, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(runnable(&sh), "実行できるファイル");
        assert_eq!(display_path("/w/docs/a.md", "/w"), "docs/a.md");
    }
}

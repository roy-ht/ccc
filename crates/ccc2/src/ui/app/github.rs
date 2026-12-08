//! GitHub の PR 連携の画面（specs/ccc2/github-pr-review.md 4.4・5.3 章）。
//!
//! - フィーチャーブランチの札の中の PR の欄（状態・未解決の数・読み直す）
//! - 承認の窓（返信・コメントの下書きと push・PR の作成の下書き）。承認したときだけ ccc2 が送る
//! - 「PR にする」の欄（人間がタイトル・説明を書いて、そのまま承認する）
//! - Project の編集の GitHub の欄（段階ごとの on/off・取り方・リポジトリ・接続を確かめる）
//! - ghtkn の agent の状態の帯と、unlock（伏せ字）・device flow の窓

use super::text_select::{CELL, LINE};
use super::*;
use crate::github::ghtkn::{self as gh_agent, AgentState};
use crate::github::{HubCmd, hub_of};
use ccc2_board::github::{GH_REFRESH, GH_SOURCE};
use ccc2_mcp::base_sync;

/// GitHub の画面の状態。
#[derive(Default)]
pub(super) struct GhUi {
    /// 承認の窓を開いているフィーチャーブランチ
    pub approve_for: Option<i64>,
    /// 承認の窓で外した下書き
    pub excluded: HashSet<i64>,
    /// push を含めるか（既定は含める）
    pub no_push: bool,
    /// 「直しを求める」の欄を開いているフィーチャーブランチ
    pub ask_fix_for: Option<i64>,
    /// 「PR にする」の欄を開いているフィーチャーブランチ
    pub pr_form_for: Option<i64>,
    pub pr_draft: bool,
    pub error: Option<String>,
    /// 承認の窓を開いたときの、手元のブランチの先頭（描くたびに git を動かさないよう、開いたときに 1 度読む）
    pub local_head: Option<String>,
}

/// GitHub の画面の入力欄。
pub(super) struct GhInputs {
    pub title: Entity<TextInput>,
    pub body: Entity<TextInput>,
    pub comment: Entity<TextInput>,
    pub pass: Entity<TextInput>,
    pub pass2: Entity<TextInput>,
    pub repo: Entity<TextInput>,
    pub interval: Entity<TextInput>,
}

impl GhInputs {
    /// 欄の値を足した設定（保存するもの）。
    pub fn settings(&self, base: &GithubSettings, cx: &gpui::App) -> GithubSettings {
        let mut g = base.clone();
        g.repo = self.repo.read(cx).text().trim().to_string();
        g.interval_sec = self
            .interval
            .read(cx)
            .text()
            .trim()
            .parse()
            .unwrap_or(60)
            .max(30);
        g
    }

    pub fn new(cx: &mut Context<BoardApp>) -> GhInputs {
        GhInputs {
            title: input(cx, "PR のタイトル"),
            body: multiline_input(cx, "PR の説明（Markdown）"),
            comment: multiline_input(
                cx,
                "修正の依頼内容（下書きを作った Epic Agent か Main session に渡します）",
            ),
            pass: cx.new(|cx| TextInput::new(cx, "パスフレーズ").masked()),
            pass2: cx.new(|cx| TextInput::new(cx, "もう一度（確認）").masked()),
            repo: input(cx, "owner/name（空なら remote の origin から）"),
            interval: input(cx, "60"),
        }
    }
}

/// 承認の窓に出す下書き（まだ送っていないもの）: PR の作成の下書きと、返信・コメントの下書き（古い順）。
fn approval_drafts(drafts: &[PrDraft]) -> (Option<&PrDraft>, Vec<&PrDraft>) {
    let open = || drafts.iter().filter(|d| d.state.is_open());
    (
        open().find(|d| d.kind == DraftKind::Create),
        open().filter(|d| d.kind != DraftKind::Create).collect(),
    )
}

fn row() -> gpui::Div {
    div().flex().flex_wrap().items_center().gap_2()
}

fn note(s: &str) -> gpui::Div {
    // row() の横並びに置いても、文の幅で枠をはみ出さず折り返すよう、最小の幅を 0 にする
    div()
        .min_w_0()
        .text_xs()
        .text_color(theme::muted())
        .child(s.to_string())
}

/// 画像の「コピー」「Finder」「プレビュー」の並び（名前が長くても縮めない）。
fn row_buttons() -> gpui::Div {
    div().flex().flex_none().gap_1()
}

/// 添付の写しを読み直し（承認したときの中身か確かめる）、クリップボードに置く形にする。
/// ブラウザが貼り付けで受け取れるのは PNG が確かなので、PNG 以外は PNG に直す（GIF は最初のコマだけになる）。
fn copy_image(
    board: &ccc2_board::Board,
    a: &ccc2_board::pr_assets::Attachment,
) -> Result<gpui::ClipboardItem, String> {
    let bytes = board.read_asset(a).map_err(crate::github::board_err)?;
    let png = clipboard_png(&a.ext, bytes)
        .map_err(|e| format!("画像「{}」をコピーできません（{e}）", a.name))?;
    Ok(gpui::ClipboardItem::from(gpui::ClipboardEntry::Image(
        gpui::Image::from_bytes(gpui::ImageFormat::Png, png),
    )))
}

/// クリップボードに置く PNG のバイト（PNG はそのまま、ほかは読み直して PNG に書き直す）。
fn clipboard_png(ext: &str, bytes: Vec<u8>) -> Result<Vec<u8>, String> {
    if ext == "png" {
        return Ok(bytes);
    }
    let img = image::load_from_memory(&bytes).map_err(|e| e.to_string())?;
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}

fn toggle_label(on: bool, label: &str) -> String {
    format!("{}{label}", if on { "☑ " } else { "☐ " })
}

impl BoardApp {
    pub(super) fn github_of(&self, project_id: Option<i64>) -> Option<GithubSettings> {
        let g = self.board.project_github(project_id?).ok()?;
        g.enabled.then_some(g)
    }

    /// 手元のブランチの先頭（git を動かすので、窓を開いたときだけ呼ぶ）。
    fn local_head_of(&self, fid: i64) -> Option<String> {
        let f = self.board.get_feature(fid).ok()?;
        ccc2_stack::Repo {
            root: f.repo.into(),
        }
        .try_rev(&format!("refs/heads/{}", f.name))
    }

    /// 「PR にする」: GitHub 連携の PR の作成を入れた Project なら欄を開く。
    pub(super) fn open_pr_form(&mut self, f: &Feature, cx: &mut Context<Self>) {
        match self.github_of(f.project_id) {
            Some(g) if g.create_on() => {
                if let Err(e) = ccc2_mcp::github::pr_base(&self.board, f) {
                    self.flash(e);
                    return;
                }
                // base を GitHub から取ってきて、遅れ・衝突の見込みを窓に出す（ccc2 の GitHub 連携が行う）
                let _ = base_sync::request(&self.board, f, base_sync::SyncWhy::Window, None);
                // Main session の下書きがあれば、それを窓で見せる
                let has_draft = self
                    .board
                    .list_pr_drafts(f.id)
                    .unwrap_or_default()
                    .iter()
                    .any(|d| d.kind == DraftKind::Create && d.state.is_open());
                if has_draft {
                    self.gh.approve_for = Some(f.id);
                    self.gh.local_head = self.local_head_of(f.id);
                } else {
                    self.gh.pr_form_for = Some(f.id);
                    self.gh.pr_draft = false;
                    let title = f.name.rsplit('/').next().unwrap_or(&f.name).replace(['-', '_'], " ");
                    self.gh_in.title.update(cx, |i, cx| i.set_text(&title, cx));
                    self.gh_in.body.update(cx, |i, cx| i.set_text("", cx));
                }
                self.gh.error = None;
                cx.notify();
            }
            _ => self.flash(format!(
                "{} の Project は GitHub 連携の「PR の作成」を ON にしていません（Project の編集の GitHub の欄で ON にすると、ここから PR を作成できます）",
                f.name
            )),
        }
    }

    /// 人間が書いた PR を、そのまま承認して作る（ccc2 が push して PR を作る）。
    fn submit_pr_form(&mut self, fid: i64, cx: &mut Context<Self>) {
        let Ok(f) = self.board.get_feature(fid) else {
            return;
        };
        let base = match ccc2_mcp::github::pr_base(&self.board, &f) {
            Ok(b) => b,
            Err(e) => {
                self.gh.error = Some(e);
                cx.notify();
                return;
            }
        };
        let r = self
            .board
            .add_pr_draft(&NewPrDraft {
                feature_id: fid,
                kind: Some(DraftKind::Create),
                title: self.gh_in.title.read(cx).text(),
                body: self.gh_in.body.read(cx).text(),
                base: Some(base),
                draft_pr: self.gh.pr_draft,
                author: "human".into(),
                ..Default::default()
            })
            .and_then(|d| self.board.approve_pr_drafts(fid, &[d.id], false));
        match r {
            Ok(()) => {
                self.gh.pr_form_for = None;
                self.flash(format!(
                    "{} の PR を作っています（push → PR の作成）",
                    f.name
                ));
            }
            Err(e) => {
                self.gh.error = Some(e.to_string().trim_start_matches("invalid: ").to_string())
            }
        }
        cx.notify();
    }

    /// PR の欄（連携を入れた Project のフィーチャーブランチだけ）。
    pub(super) fn pr_section(&self, f: &Feature, cx: &mut Context<Self>) -> Option<AnyElement> {
        let g = self.github_of(f.project_id)?;
        if f.is_trunk() {
            return None;
        }
        let id = f.id;
        let read = self.board.pr_read(id).ok().flatten();
        let threads = self.board.pr_threads(id).unwrap_or_default();
        let drafts = self.board.list_pr_drafts(id).unwrap_or_default();
        let open: Vec<&PrDraft> = drafts
            .iter()
            .filter(|d| d.state.is_open() || d.state == DraftState::Approved)
            .collect();
        let has_pr = f.pr_number.is_some() || f.pr_url.is_some();
        if !has_pr && open.is_empty() && self.gh.pr_form_for != Some(id) {
            return None;
        }
        let mut col = div().flex().flex_col().gap_1().pl_4().text_xs();
        if has_pr {
            let unresolved = threads.iter().filter(|t| !t.resolved).count();
            let new = threads.iter().filter(|t| t.is_new()).count();
            let state = match &read {
                Some(r) if r.merged => "マージ済み".to_string(),
                Some(r) if r.state == "closed" => "閉じた".to_string(),
                Some(r) if r.read_at.is_some() => "開いている".to_string(),
                _ => "まだ取得していません".to_string(),
            };
            let waiting = self
                .board
                .get_meta(&format!("{GH_REFRESH}{id}"))
                .ok()
                .flatten()
                .is_some();
            let src = self
                .board
                .get_meta(&format!("{GH_SOURCE}{}", g.source()))
                .ok()
                .flatten()
                .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
                .and_then(|v| v["label"].as_str().map(str::to_string))
                .unwrap_or_else(|| "まだ使っていません".into());
            let mut r = row()
                .child(self.main_chip(
                    format!(
                        "PR #{}",
                        read.as_ref().map(|r| r.number).or(f.pr_number).unwrap_or(0)
                    ),
                    theme::accent(),
                ))
                .child(
                    div()
                        .text_color(theme::dim())
                        .child(self.main_text(state, CELL)),
                )
                .children(
                    // 人ごとの最新の判定（本文だけの承認・変更の求めも見えるように）
                    read.as_ref()
                        .map(|r| ccc2_board::pr_verdict::latest_verdicts(&r.reviews))
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|v| v.approved() || v.changes_requested())
                        .map(|v| {
                            chip(
                                &format!("{} {}", v.author, v.label()),
                                if v.approved() {
                                    theme::ok()
                                } else {
                                    theme::danger()
                                },
                            )
                            .into_any_element()
                        }),
                )
                .child(chip(
                    &format!("未解決 {unresolved}"),
                    if unresolved > 0 {
                        theme::warn()
                    } else {
                        theme::ok()
                    },
                ))
                .when(new > 0, |d| {
                    d.child(chip(&format!("新しい {new}"), theme::danger()))
                })
                .children(read.as_ref().filter(|r| r.read_at.is_some()).map(|r| {
                    // 会話欄の普通のコメント（ccc2 が送ったものを除く）
                    let (total, new_c) = ccc2_board::pr_comments::summary(r, &drafts);
                    chip(
                        &if new_c.is_empty() {
                            format!("コメント {total}")
                        } else {
                            format!("コメント {total}（新しい {}）", new_c.len())
                        },
                        if new_c.is_empty() {
                            theme::dim()
                        } else {
                            theme::danger()
                        },
                    )
                    .into_any_element()
                }))
                .child(div().min_w_0().text_color(theme::dim()).child(format!(
                    "最終取得: {}・取得方法 {}（{src}）",
                    ccc2_mcp::github::ago(read.as_ref().and_then(|r| r.read_at)),
                    g.source()
                )));
            let src = g.source().to_string();
            r = r.child(div().flex_1()).child(button(
                &format!("gh-token-retry-{id}"),
                "トークンを再取得",
                theme::dim(),
                // 取り方が「使えます」のままでも押せる（外でトークンを取り消した・SSO の認可を済ませたとき）
                cx.listener(move |this, _, _, cx| {
                    if let Some(h) = hub_of(&this.account.id) {
                        h.lock().unwrap().cmds.push(HubCmd::Retry(src.clone()));
                    }
                    this.flash("覚えたトークンを捨てました。次に取得するときに取り直します");
                    cx.notify();
                }),
            ));
            r = r.children(self.relogin_button(&format!("gh-relogin-{id}"), g.source(), cx));
            r = r.child(button(
                &format!("gh-refresh-{id}"),
                if waiting {
                    "再取得を待っています"
                } else {
                    "再取得"
                },
                theme::dim(),
                cx.listener(move |this, _, _, cx| {
                    let _ = this
                        .board
                        .set_meta(&format!("{GH_REFRESH}{id}"), &now_ms().to_string());
                    cx.notify();
                }),
            ));
            if let Some(url) = read
                .as_ref()
                .map(|r| r.url.clone())
                .filter(|u| !u.is_empty())
                .or(f.pr_url.clone())
            {
                r = r.child(button(
                    &format!("gh-open-{id}"),
                    "GitHub で開く",
                    theme::dim(),
                    cx.listener(move |_, _, _, cx| cx.open_url(&url)),
                ));
            }
            col = col.child(r);
            // GitHub 上の先頭・手元との関係（読んだ時点）・衝突の有無
            if let Some(rd) = read
                .as_ref()
                .filter(|r| r.read_at.is_some() && !r.head_sha.is_empty())
                .filter(|r| r.state == "open" && !r.merged)
            {
                let conflict = rd.conflict_text();
                let color = if rd.conflict_computing() {
                    theme::dim()
                } else if rd.conflict == Some(true) {
                    theme::danger()
                } else {
                    theme::ok()
                };
                let mut head = format!(
                    "GitHub 上の先頭 {}",
                    ccc2_mcp::github::short_sha(&rd.head_sha)
                );
                if !rd.relation.is_empty() {
                    head.push_str(&format!("（取得した時点で{}）", rd.relation));
                }
                if rd.prev_head_sha.is_some() {
                    head.push_str(&format!(
                        "・{} に {} から変わった{}",
                        ccc2_mcp::github::ago(rd.head_seen_at),
                        ccc2_mcp::github::short_sha(rd.prev_head_sha.as_deref().unwrap_or("")),
                        if rd.force_pushed == Some(true) {
                            "（force push）"
                        } else {
                            ""
                        }
                    ));
                }
                col = col.child(
                    row()
                        .when(!conflict.is_empty(), |d| d.child(chip(&conflict, color)))
                        .child(
                            div()
                                .min_w_0()
                                .text_color(theme::dim())
                                .child(self.main_text(head, CELL)),
                        ),
                );
            }
            if let Some(e) = read.as_ref().and_then(|r| r.error.clone()) {
                col = col.child(
                    div()
                        .text_color(theme::danger())
                        .child(self.main_text(format!("⚠ {e}"), LINE)),
                );
            }
        }
        let pending = open.iter().filter(|d| d.state.is_open()).count();
        if pending > 0 && self.gh.approve_for != Some(id) {
            col = col.child(
                row()
                    .child(chip(&format!("承認待ちの下書き {pending}"), theme::warn()))
                    .child(button(
                        &format!("gh-approve-open-{id}"),
                        "下書きを確認・承認",
                        theme::accent(),
                        cx.listener(move |this, _, _, cx| {
                            this.gh.approve_for = Some(id);
                            this.gh.local_head = this.local_head_of(id);
                            this.gh.excluded.clear();
                            this.gh.no_push = false;
                            this.gh.error = None;
                            cx.notify();
                        }),
                    )),
            );
        }
        if open.iter().any(|d| d.state == DraftState::Approved) {
            col = col.child(
                div()
                    .text_color(theme::dim())
                    .child("承認した下書きを送っています…"),
            );
        }
        if self.gh.approve_for == Some(id) {
            col = col.child(self.approval_view(f, &g, &drafts, &threads, read.as_ref(), cx));
        }
        if self.gh.pr_form_for == Some(id) {
            col = col.child(self.pr_form_view(f, cx));
        }
        // 送った結果（最近のもの）
        for d in drafts
            .iter()
            .rev()
            .filter(|d| matches!(d.state, DraftState::Sent | DraftState::Failed))
            .take(3)
        {
            col = col.child(
                div()
                    .text_color(if d.state == DraftState::Failed {
                        theme::danger()
                    } else {
                        theme::dim()
                    })
                    .child(self.main_text(
                        format!(
                            "下書き #{} [{}] {}",
                            d.id,
                            d.state.label(),
                            d.result.clone().unwrap_or_default()
                        ),
                        LINE,
                    )),
            );
            // 送った下書きの画像は、ここから GitHub の画面に貼る
            if d.state == DraftState::Sent
                && let Some(a) = self.attachments_view(d, true, cx)
            {
                col = col.child(a);
            }
        }
        Some(col.into_any_element())
    }

    /// base との関係の欄（PR を作る欄・承認の窓）: GitHub の base に追従しているか・遅れの数・衝突の見込み（見立て）。
    /// 遅れていれば載せ替えを促す。GitHub から取ってこられないときは「確かめられていない（最後に取ってきた時刻）」を出す。
    fn base_view(&self, f: &Feature, cx: &mut Context<Self>) -> AnyElement {
        let id = f.id;
        let pending = base_sync::pending(&self.board, id).is_some();
        let st = base_sync::load(&self.board, id);
        let mut col = div()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded_md()
            .bg(theme::card())
            .text_xs()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("base との関係"),
            );
        let mut buttons = row();
        match &st {
            _ if pending => {
                col = col.child(note("GitHub から base を取ってきています…"));
            }
            None => {
                col = col.child(note("まだ確かめていません"));
            }
            Some(s) => {
                let warn = !s.verified() || s.diverged();
                col = col.child(
                    div()
                        .min_w_0()
                        .text_color(if warn {
                            gpui::Hsla::from(theme::warn())
                        } else {
                            theme::muted()
                        })
                        .child(s.local_text()),
                );
                col = col.child(
                    div()
                        .min_w_0()
                        .text_color(if s.behind > 0 {
                            gpui::Hsla::from(theme::warn())
                        } else {
                            theme::muted()
                        })
                        .child(s.behind_text(&f.name)),
                );
                if let Some(t) = &s.triage {
                    for l in t.text().lines() {
                        col = col.child(div().min_w_0().child(l.to_string()));
                    }
                }
                col = col.child(note(&format!(
                    "確かめた時刻: {}",
                    ccc2_mcp::github::ago(Some(s.at))
                )));
                if s.behind > 0 && f.state == FeatureState::Open {
                    buttons = buttons.child(button(
                        &format!("gh-base-restack-{id}"),
                        &format!("{} の最新を取り込む", s.base),
                        theme::warn(),
                        cx.listener(move |this, _, _, cx| {
                            this.feature_op(id, changes::FeatureOp::Restack, cx)
                        }),
                    ));
                }
            }
        }
        if !pending {
            buttons = buttons.child(button(
                &format!("gh-base-sync-{id}"),
                "GitHub から確かめ直す",
                theme::dim(),
                cx.listener(move |this, _, _, cx| {
                    if let Ok(f) = this.board.get_feature(id) {
                        let _ =
                            base_sync::request(&this.board, &f, base_sync::SyncWhy::Window, None);
                    }
                    cx.notify();
                }),
            ));
        }
        col.child(buttons).into_any_element()
    }

    fn pr_form_view(&self, f: &Feature, cx: &mut Context<Self>) -> AnyElement {
        let id = f.id;
        let base = ccc2_mcp::github::pr_base(&self.board, f).unwrap_or_default();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded_md()
            .border_1()
            .border_color(theme::accent())
            .bg(theme::panel())
            .child(div().font_weight(FontWeight::SEMIBOLD).child(format!("PR を作成: {} → {base}", f.name)))
            .child(note("「PR を作成」を押すと、ccc2 がブランチを origin へ push して PR を作り、このブランチをレビュー待ち（凍結）にします。新しい作業は子のブランチへ積みます"))
            .child(self.base_view(f, cx))
            .child(div().flex().child(self.gh_in.title.clone()))
            .child(div().flex().min_h(px(80.)).child(self.gh_in.body.clone()))
            .child(
                row()
                    .child(button(
                        &format!("gh-prdraft-{id}"),
                        &toggle_label(self.gh.pr_draft, "draft の PR にする"),
                        theme::dim(),
                        cx.listener(|this, _, _, cx| {
                            this.gh.pr_draft = !this.gh.pr_draft;
                            cx.notify();
                        }),
                    ))
                    .child(div().flex_1())
                    .child(button(
                        &format!("gh-prcreate-{id}"),
                        "PR を作成",
                        theme::accent(),
                        cx.listener(move |this, _, _, cx| this.submit_pr_form(id, cx)),
                    ))
                    .child(button(
                        &format!("gh-prcancel-{id}"),
                        "キャンセル",
                        theme::dim(),
                        cx.listener(|this, _, _, cx| {
                            this.gh.pr_form_for = None;
                            cx.notify();
                        }),
                    )),
            )
            .when_some(self.gh.error.clone(), |d, e| d.child(div().text_color(theme::danger()).child(e)))
            .into_any_element()
    }

    /// 承認の窓（返信・コメントの下書きと push、PR の作成の下書き）。
    fn approval_view(
        &self,
        f: &Feature,
        g: &GithubSettings,
        drafts: &[PrDraft],
        threads: &[PrThread],
        read: Option<&PrRead>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = f.id;
        let mut card = div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded_md()
            .border_1()
            .border_color(theme::warn())
            .bg(theme::panel());
        let (create, replies) = approval_drafts(drafts);
        // PR の作成の下書き
        if let Some(d) = create {
            let did = d.id;
            card = card
                .child(div().font_weight(FontWeight::SEMIBOLD).child(format!(
                    "PR の下書き #{did}: {} → {}{}",
                    f.name,
                    d.base.clone().unwrap_or_default(),
                    if d.draft_pr { "（draft）" } else { "" }
                )))
                .child(div().child(format!("タイトル: {}", d.title)))
                .child(div().p_2().rounded_md().bg(theme::card()).child(if d.body.is_empty() { "（説明なし）".to_string() } else { d.body.clone() }))
                .child(self.base_view(f, cx))
                .when_some(self.attachments_view(d, false, cx), |c, a| c.child(a))
                .when_some(d.result.clone(), |c, r| c.child(div().text_color(theme::danger()).child(r)))
                .child(note("承認すると、ccc2 がブランチを origin へ push して PR を作り、このブランチをレビュー待ち（凍結）にします"))
                .child(
                    row()
                        .child(button(
                            &format!("gh-create-ok-{did}"),
                            "承認して作成",
                            theme::accent(),
                            cx.listener(move |this, _, _, cx| {
                                match this.board.approve_pr_drafts(id, &[did], false) {
                                    Ok(()) => {
                                        this.gh.approve_for = None;
                                        this.flash("PR を作っています（push → PR の作成）");
                                    }
                                    Err(e) => this.gh.error = Some(e.to_string()),
                                }
                                cx.notify();
                            }),
                        ))
                        .child(button(
                            &format!("gh-create-fix-{did}"),
                            "修正を依頼…",
                            theme::dim(),
                            cx.listener(move |this, _, _, cx| {
                                this.gh.ask_fix_for = Some(id);
                                cx.notify();
                            }),
                        ))
                        .child(button(
                            &format!("gh-create-drop-{did}"),
                            "削除",
                            theme::danger(),
                            cx.listener(move |this, _, _, cx| this.delete_pr_draft(id, did, cx)),
                        )),
                );
        }
        if !replies.is_empty() {
            let chosen: Vec<i64> = replies
                .iter()
                .map(|d| d.id)
                .filter(|i| !self.gh.excluded.contains(i))
                .collect();
            card = card.child(div().font_weight(FontWeight::SEMIBOLD).child(format!(
                "PR #{} 返信の下書き（{} 件）",
                read.map(|r| r.number).or(f.pr_number).unwrap_or(0),
                replies.len()
            )));
            for d in &replies {
                let did = d.id;
                let on = !self.gh.excluded.contains(&did);
                let head = match d.kind {
                    DraftKind::Reply => {
                        let t = d
                            .thread_id
                            .and_then(|tid| threads.iter().find(|t| t.id == tid));
                        match t {
                            Some(t) => format!(
                                "#{} {}:{}{}",
                                t.id,
                                t.path,
                                t.line.map(|l| l.to_string()).unwrap_or("-".into()),
                                if t.outdated {
                                    "（古くなった）"
                                } else {
                                    ""
                                }
                            ),
                            None => "（スレッドが見つかりません）".into(),
                        }
                    }
                    _ => "会話欄へのコメント".into(),
                };
                let first = d
                    .thread_id
                    .and_then(|tid| threads.iter().find(|t| t.id == tid))
                    .and_then(|t| t.comments.as_array().and_then(|a| a.last().cloned()))
                    .map(|c| {
                        format!(
                            "{}: {}",
                            c["author"].as_str().unwrap_or(""),
                            c["body"].as_str().unwrap_or("")
                        )
                    })
                    .unwrap_or_default();
                card = card.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .p_2()
                        .rounded_md()
                        .border_1()
                        .border_color(theme::border())
                        .bg(theme::card())
                        .child(
                            row()
                                .child(button(
                                    &format!("gh-pick-{did}"),
                                    &toggle_label(on, "送る"),
                                    if on { theme::ok() } else { theme::dim() },
                                    cx.listener(move |this, _, _, cx| {
                                        if !this.gh.excluded.remove(&did) {
                                            this.gh.excluded.insert(did);
                                        }
                                        cx.notify();
                                    }),
                                ))
                                .child(button(
                                    &format!("gh-del-{did}"),
                                    "削除",
                                    theme::danger(),
                                    cx.listener(move |this, _, _, cx| {
                                        this.delete_pr_draft(id, did, cx)
                                    }),
                                ))
                                .child(chip(&format!("#{did}"), theme::dim()))
                                .child(
                                    div()
                                        .min_w_0()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(head),
                                )
                                .when(d.resolve, |r| {
                                    r.child(chip("送った後に解決済みにする", theme::accent()))
                                })
                                .when_some(d.epic_id, |r, e| {
                                    r.child(chip(&format!("Epic #{e}"), theme::dim()))
                                }),
                        )
                        .when(!first.is_empty(), |c| {
                            c.child(div().text_color(theme::dim()).child(first))
                        })
                        .child(div().child(format!("下書き: {}", d.body)))
                        .when_some(self.attachments_view(d, false, cx), |c, a| c.child(a))
                        .when_some(d.result.clone(), |c, r| {
                            c.child(div().text_color(theme::danger()).child(r))
                        }),
                );
            }
            // 送る順と push
            let local = self.gh.local_head.clone();
            let pr_head = read.map(|r| r.head_sha.clone()).unwrap_or_default();
            let need_push = local.as_deref().is_some_and(|l| l != pr_head);
            let push = g.push_on() && need_push && !self.gh.no_push;
            let order = format!(
                "送る順: {}返信・コメント {} 件 → 解決 {} 件",
                if push {
                    format!(
                        "push（{} → origin の {}）→ ",
                        f.name,
                        read.map(|r| r.head_ref.clone()).unwrap_or_default()
                    )
                } else {
                    String::new()
                },
                chosen.len(),
                replies
                    .iter()
                    .filter(|d| chosen.contains(&d.id) && d.resolve)
                    .count()
            );
            card = card.child(div().text_color(theme::dim()).child(order));
            if need_push && g.push_on() {
                card = card.child(button(
                    &format!("gh-push-{id}"),
                    &toggle_label(!self.gh.no_push, "push も ccc2 がする（PR の先頭が変わっていなければ上書き〔force-with-lease〕）"),
                    theme::dim(),
                    cx.listener(|this, _, _, cx| {
                        this.gh.no_push = !this.gh.no_push;
                        cx.notify();
                    }),
                ));
            } else if need_push {
                card = card.child(div().text_color(theme::warn()).child(format!(
                    "手元の {} の先頭（{}）が PR の先頭（{}）と違います。push してから承認してください（Project の設定で「push も ccc2 が」を ON にすると、ここで push できます）",
                    f.name,
                    local.as_deref().map(|s| &s[..s.len().min(10)]).unwrap_or("-"),
                    &pr_head[..pr_head.len().min(10)]
                )));
            }
            let ids = chosen.clone();
            card = card.child(
                row()
                    .child(button(
                        &format!("gh-send-{id}"),
                        "承認して送る",
                        theme::accent(),
                        cx.listener(move |this, _, _, cx| {
                            if ids.is_empty() {
                                this.gh.error = Some("送る下書きを選んでください".into());
                            } else {
                                match this.board.approve_pr_drafts(id, &ids, push) {
                                    Ok(()) => {
                                        this.gh.approve_for = None;
                                        this.flash("承認しました。ccc2 が送ります");
                                    }
                                    Err(e) => this.gh.error = Some(e.to_string()),
                                }
                            }
                            cx.notify();
                        }),
                    ))
                    .child(button(
                        &format!("gh-fix-{id}"),
                        "修正を依頼…",
                        theme::dim(),
                        cx.listener(move |this, _, _, cx| {
                            this.gh.ask_fix_for = Some(id);
                            cx.notify();
                        }),
                    ))
                    .child(button(
                        &format!("gh-drop-{id}"),
                        "選んだ下書きをすべて送らない",
                        theme::danger(),
                        {
                            let ids = chosen;
                            cx.listener(move |this, _, _, cx| {
                                for d in &ids {
                                    let _ = this.board.set_pr_draft_state(
                                        *d,
                                        DraftState::Dropped,
                                        Some("人間が送らないと決めました"),
                                    );
                                }
                                this.gh.approve_for = None;
                                cx.notify();
                            })
                        },
                    )),
            );
        }
        if self.gh.ask_fix_for == Some(id) {
            card = card
                .child(
                    div()
                        .flex()
                        .min_h(px(60.))
                        .child(self.gh_in.comment.clone()),
                )
                .child(row().child(button(
                    &format!("gh-fix-send-{id}"),
                    "修正を依頼",
                    theme::accent(),
                    cx.listener(move |this, _, _, cx| this.ask_fix(id, cx)),
                )));
        }
        card = card
            .when_some(self.gh.error.clone(), |c, e| {
                c.child(div().text_color(theme::danger()).child(e))
            })
            .child(row().child(div().flex_1()).child(button(
                &format!("gh-approve-close-{id}"),
                "閉じる",
                theme::dim(),
                cx.listener(|this, _, _, cx| {
                    this.gh.approve_for = None;
                    this.gh.ask_fix_for = None;
                    cx.notify();
                }),
            )));
        card.into_any_element()
    }

    /// 下書きに添付した画像（承認の窓・送った後の PR の欄）。画像ごとに 1 行で、名前・大きさと、
    /// 「コピー」（画像をクリップボードへ。GitHub の画面に貼れる）・「Finder」（写しの場所を示す。そこから GitHub の画面へドラッグできる）・
    /// 「プレビュー」（原寸の窓で開く）を出す。縮小の画像は出さない（欄に大きな余白ができるため）。
    /// 画像は GitHub に上げない（`sent` なら貼る案内、そうでなければ送るときの説明を出す）。添付が無ければ None。
    fn attachments_view(
        &self,
        d: &PrDraft,
        sent: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if d.attachments.is_empty() {
            return None;
        }
        // 縮小の画像は出さず、画像ごとに 1 行（名前・大きさは長くても行の中で切り、ボタンは縮めない）
        let mut list = div().flex().flex_col().gap_1();
        for (i, a) in d.attachments.iter().enumerate() {
            let label = format!("{}. {}", i + 1, a.label());
            let item: AnyElement = match self.board.asset_path(a) {
                Ok(path) => {
                    let a2 = a.clone();
                    let reveal = path.clone();
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_xs()
                                .truncate()
                                .child(label),
                        )
                        .child(
                            row_buttons()
                                .child(button(
                                    &format!("gh-att-copy-{}-{i}", d.id),
                                    "コピー",
                                    theme::accent(),
                                    cx.listener(move |this, _, _, cx| {
                                        match copy_image(&this.board, &a2) {
                                            Ok(item) => {
                                                cx.write_to_clipboard(item);
                                                this.flash(format!(
                                                    "画像「{}」をクリップボードにコピーしました。GitHub の画面の印の位置に貼ってください",
                                                    a2.name
                                                ));
                                            }
                                            Err(e) => this.flash(e),
                                        }
                                        cx.notify();
                                    }),
                                ))
                                .child(button(
                                    &format!("gh-att-reveal-{}-{i}", d.id),
                                    "Finder",
                                    theme::dim(),
                                    move |_, _, _| {
                                        let _ = std::process::Command::new("open")
                                            .arg("-R")
                                            .arg(&reveal)
                                            .spawn();
                                    },
                                ))
                                .child(button(
                                    &format!("gh-att-preview-{}-{i}", d.id),
                                    "プレビュー",
                                    theme::dim(),
                                    move |_, _, cx| crate::ui::image_view::open(path.clone(), cx),
                                )),
                        )
                        .into_any_element()
                }
                Err(e) => div()
                    .min_w_0()
                    .text_xs()
                    .text_color(theme::warn())
                    .child(format!("{label}: {e}"))
                    .into_any_element(),
            };
            list = list.child(item);
        }
        let head = if sent {
            format!(
                "手動で貼り付ける画像 {} 枚: GitHub の画面でコメント・説明を編集し、「（画像 n「名前」: …ここに貼ってください）」の印を、「コピー」でコピーした画像の貼り付け（⌘V）に置き換えてください（「Finder」で示したコピーをドラッグしても貼れます）",
                d.attachments.len()
            )
        } else {
            format!(
                "添付の画像 {} 枚（GitHub には上げません。承認すると、本文の attachment:<名前・番号> の位置〔無ければ末尾〕を「ここに貼ってください」の印にして送ります。送った後に、ここか PR の欄の「コピー」で GitHub の画面に貼ってください）",
                d.attachments.len()
            )
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_xs().text_color(theme::dim()).child(head))
                .child(list)
                .when_some(d.assets.as_ref().filter(|u| u.has_ref()), |c, u| {
                    c.child(div().text_xs().text_color(theme::dim()).child(u.label()))
                })
                .into_any_element(),
        )
    }

    /// 承認の窓の下書きのカードの「削除」: その下書きだけを送らない（取り下げ）にする。
    /// 送った・送っている途中のものは断る（窓のカードはまだ送っていないものだけ）。残りが無くなれば窓を閉じる。
    pub(super) fn delete_pr_draft(&mut self, fid: i64, did: i64, cx: &mut Context<Self>) {
        match self.board.withdraw_pr_draft(did, "人間が削除しました") {
            Ok(d) => {
                self.gh.excluded.remove(&did);
                self.gh.error = None;
                let text = if d.kind == DraftKind::Create {
                    format!("PR の作成の下書き #{did} を削除しました（送らない）")
                } else {
                    format!("下書き #{did} を削除しました（送らない）")
                };
                if d.kind == DraftKind::Create {
                    // PR の作成は Main session が置くので、Main に知らせる（前の「取り下げ」と同じ）
                    self.tell_main(d.epic_id, format!("feature:{fid}"), &text);
                } else {
                    let _ = self.board.add_message(
                        &human_msg(
                            d.epic_id,
                            MessageKind::Judgment,
                            format!("（画面で）{text}"),
                        )
                        .reference(format!("feature:{fid}")),
                    );
                }
                let left = self.board.list_pr_drafts(fid).unwrap_or_default();
                if approval_drafts(&left) == (None, vec![]) {
                    self.gh.approve_for = None;
                    self.gh.ask_fix_for = None;
                }
                self.flash(text);
            }
            Err(e) => {
                self.gh.error = Some(e.to_string().trim_start_matches("invalid: ").to_string())
            }
        }
        cx.notify();
    }

    /// 「直しを求める」: 下書きを作った Epic Agent（動いていれば）か Main session に、コメントを渡す。
    fn ask_fix(&mut self, fid: i64, cx: &mut Context<Self>) {
        let text = self.gh_in.comment.read(cx).text();
        if text.trim().is_empty() {
            self.gh.error = Some("修正の依頼内容を書いてください".into());
            cx.notify();
            return;
        }
        let drafts: Vec<PrDraft> = self
            .board
            .list_pr_drafts(fid)
            .unwrap_or_default()
            .into_iter()
            .filter(|d| d.state.is_open())
            .collect();
        let ids: Vec<String> = drafts.iter().map(|d| format!("#{}", d.id)).collect();
        for d in &drafts {
            let _ = self.board.set_pr_draft_state(
                d.id,
                d.state,
                Some(&format!("修正を依頼されました: {}", text.trim())),
            );
        }
        let body = format!(
            "人間が PR の下書き（{}）の修正を依頼しました: {}",
            ids.join("・"),
            text.trim()
        );
        let epic = drafts.iter().filter_map(|d| d.epic_id).find_map(|e| {
            self.epic(e)
                .filter(|e| !e.state.is_finished())
                .map(|e| e.id)
        });
        match epic {
            Some(e) => {
                let _ = self.board.enqueue(&format!("epic-{e}"), &format!("[ccc] {body}。修正して同じツール（pr_reply_draft・pr_comment_draft）で書き直してください"));
                let _ = self
                    .board
                    .add_message(&human_msg(Some(e), MessageKind::Instruction, body));
            }
            None => self.tell_main(
                None,
                format!("feature:{fid}"),
                &format!(
                    "{body}（下書きを作った Epic は終わっているので、開き直すか指示してください）"
                ),
            ),
        }
        self.gh_in.comment.update(cx, |i, cx| i.clear(cx));
        self.gh.ask_fix_for = None;
        self.gh.approve_for = None;
        self.flash("修正を依頼しました");
        cx.notify();
    }

    // ---- Project の編集 ----------------------------------------------------

    pub(super) fn load_github_form(
        &mut self,
        pid: Option<i64>,
        cx: &mut Context<Self>,
    ) -> GithubSettings {
        let g = pid
            .and_then(|p| self.board.project_github(p).ok())
            .unwrap_or_default();
        // 取り方は設定の画面で変わるので、開くたびに設定ファイルから読み直す（再起動なしで選べる）
        if let Some(a) = crate::config::Config::load()
            .ok()
            .and_then(|c| c.accounts.into_iter().find(|a| a.id == self.account.id))
        {
            self.account.github = a.github;
        }
        self.gh_in.repo.update(cx, |i, cx| i.set_text(&g.repo, cx));
        self.gh_in
            .interval
            .update(cx, |i, cx| i.set_text(&g.interval_sec.to_string(), cx));
        g
    }

    pub(super) fn github_form_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(f) = self.project_form.as_ref() else {
            return div().into_any_element();
        };
        let g = f.gh.clone();
        let set = |label: &str, on: bool, key: &'static str, apply: fn(&mut GithubSettings)| {
            button(
                &format!("pf-gh-{key}"),
                &toggle_label(on, label),
                if on { theme::ok() } else { theme::dim() },
                cx.listener(move |this, _, _, cx| {
                    if let Some(f) = this.project_form.as_mut() {
                        apply(&mut f.gh);
                    }
                    cx.notify();
                }),
            )
            .into_any_element()
        };
        let names = self.account.github.names();
        let mut sources = row().child(
            div()
                .w(px(100.))
                .flex_shrink_0()
                .text_color(theme::dim())
                .child("トークンの\n取得方法"),
        );
        for n in names {
            let on = g.source() == n;
            let label = self
                .account
                .github
                .source(&n)
                .map(|d| format!("{n}（{}）", d.type_name()))
                .unwrap_or(n.clone());
            let name = n.clone();
            sources = sources.child(button(
                &format!("pf-gh-src-{n}"),
                &format!("{}{label}", if on { "● " } else { "○ " }),
                if on { theme::ok() } else { theme::dim() },
                cx.listener(move |this, _, _, cx| {
                    if let Some(f) = this.project_form.as_mut() {
                        f.gh.token_source = name.clone();
                    }
                    cx.notify();
                }),
            ));
        }
        let state = self
            .board
            .get_meta(&format!("{GH_SOURCE}{}", g.source()))
            .ok()
            .flatten()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
            .and_then(|v| v["label"].as_str().map(str::to_string))
            .unwrap_or_else(|| "まだ使っていません".into());
        let check = f.editing.and_then(|pid| {
            hub_of(&self.account.id).and_then(|h| h.lock().unwrap().checks.get(&pid).cloned())
        });
        let src_name = g.source().to_string();
        let account = self.account.id.clone();
        let editing = f.editing;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(theme::border())
            .child(div().font_weight(FontWeight::SEMIBOLD).child("GitHub 連携（既定はすべて OFF）"))
            .child(help_text("ON にしたときだけ、ccc2（このアプリ）が GitHub と話します。エージェントにはトークンを渡さず、取得した中身と下書きのツールだけを渡します。外に出る操作（返信・解決・push・PR の作成・レビューの送信）は、画面で承認したときだけ ccc2 が送ります"))
            .child(row()
                .child(set("PR を取得（ツール・PR の欄）", g.enabled, "enabled", |g| g.enabled = !g.enabled))
                .child(set("定期的に取得（polling）", g.polling, "polling", |g| g.polling = !g.polling))
                .child(set("新しいレビューで、指摘を直す Epic を自動作成", g.auto_review_fix, "auto", |g| g.auto_review_fix = !g.auto_review_fix)))
            .child(row()
                .child(set("返信の下書きと送信", g.replies, "replies", |g| g.replies = !g.replies))
                .child(set("push も ccc2 が", g.push, "push", |g| g.push = !g.push))
                .child(set("PR の作成", g.create_pr, "create", |g| g.create_pr = !g.create_pr))
                .child(set("他の人の PR のレビュー", g.review_prs, "review_prs", |g| g.review_prs = !g.review_prs)))
            .child(sources)
            .child(note(&format!("取得方法は設定の「GitHub 連携」で追加・編集・削除できます（書いていなければ default = gh）。今の状態: {state}")))
            .child(row()
                .child(button(
                    "pf-gh-sources",
                    "取得方法を設定で編集",
                    theme::dim(),
                    cx.listener(|this, _, _, cx| {
                        crate::ui::workspace::open_settings_section(
                            Some(this.account.id.clone()),
                            crate::ui::settings::Section::Github,
                            cx,
                        );
                    }),
                )))
            .child(row()
                .child(div().w(px(100.)).flex_shrink_0().text_color(theme::dim()).child("リポジトリ"))
                .child(div().flex_1().flex().child(self.gh_in.repo.clone())))
            .child(row()
                .child(div().w(px(100.)).flex_shrink_0().text_color(theme::dim()).child("取得の間隔（秒）"))
                .child(div().w(px(80.)).flex().child(self.gh_in.interval.clone()))
                .child(note("下限は 30 秒です。変わっていなければ rate limit に数えません")))
            .child(row()
                .when_some(editing, |r, pid| {
                    let account = account.clone();
                    r.child(button(
                        "pf-gh-check",
                        "接続を確かめる（保存した設定で）",
                        theme::accent(),
                        cx.listener(move |_, _, _, cx| {
                            if let Some(h) = hub_of(&account) {
                                h.lock().unwrap().cmds.push(HubCmd::Check(pid));
                            }
                            cx.notify();
                        }),
                    ))
                })
                .child(button(
                    "pf-gh-retry",
                    "トークンを再取得",
                    theme::dim(),
                    cx.listener(move |this, _, _, cx| {
                        if let Some(h) = hub_of(&this.account.id) {
                            h.lock().unwrap().cmds.push(HubCmd::Retry(src_name.clone()));
                        }
                        cx.notify();
                    }),
                ))
                .children(self.relogin_button("pf-gh-relogin", g.source(), cx)))
            .when_some(check, |d, c| d.child(div().text_xs().child(c)))
            .into_any_element()
    }

    // ---- ghtkn の agent ----------------------------------------------------

    /// 「ログインし直す（revoke → auth）」のボタン（取り方が ghtkn のときだけ）。
    pub(super) fn relogin_button(
        &self,
        id: &str,
        source: &str,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !matches!(
            self.account.github.source(source),
            Some(ccc2_github::SourceDef::Ghtkn { .. })
        ) {
            return None;
        }
        let name = source.to_string();
        Some(
            button(
                id,
                "ログインし直す（revoke → auth）",
                theme::dim(),
                cx.listener(move |this, _, _, cx| {
                    match hub_of(&this.account.id) {
                        Some(h) => {
                            h.lock().unwrap().cmds.push(HubCmd::Relogin(name.clone()));
                            gh_agent::show_login();
                            this.flash("古いトークンを取り消して、ログインし直します（出てくるコードを GitHub に入れてください）");
                        }
                        None => this.flash("このアカウントの GitHub 連携が動いていません"),
                    }
                    cx.notify();
                }),
            )
            .into_any_element(),
        )
    }

    /// ghtkn の agent の状態の帯（ghtkn の取り方を使う Project があるときだけ）。
    pub(super) fn ghtkn_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let v = gh_agent::view().lock().unwrap().clone();
        if !v.wanted {
            return None;
        }
        let color = match v.agent {
            AgentState::Unlocked { .. } => theme::ok(),
            AgentState::Locked { .. } | AgentState::NotRunning => theme::warn(),
            _ => theme::danger(),
        };
        let mut r = row()
            .px_3()
            .py_1()
            .text_xs()
            .child(chip("ghtkn の agent", color))
            .child(div().min_w_0().child(v.agent.label()))
            .child(div().min_w_0().text_color(theme::dim()).child(format!(
                "agent {}・CLI {}{}",
                v.agent_version.clone().filter(|s| !s.is_empty()).unwrap_or("-".into()),
                v.cli_version.clone().unwrap_or("-".into()),
                if v.started_pid.is_some() { "・ccc2 が起動" } else { "" }
            )));
        if v.version_mismatch() {
            r = r
                .child(chip("agent の再起動が要ります", theme::warn()))
                .child(button(
                    "gh-agent-restart",
                    "再起動",
                    theme::warn(),
                    cx.listener(|_, _, _, cx| {
                        gh_agent::restart_by_human();
                        cx.notify();
                    }),
                ));
        }
        if matches!(v.agent, AgentState::Locked { .. }) {
            r = r.child(button(
                "gh-agent-unlock",
                "unlock…",
                theme::accent(),
                cx.listener(|_, _, _, cx| {
                    gh_agent::view().lock().unwrap().unlock_wanted = true;
                    cx.notify();
                }),
            ));
        }
        if v.agent == AgentState::NotRunning {
            r = r.child(button(
                "gh-agent-start",
                "起動する",
                theme::accent(),
                cx.listener(|_, _, _, cx| {
                    gh_agent::start_by_human();
                    cx.notify();
                }),
            ));
        }
        r = r.child(button(
            "gh-agent-login",
            "GitHub にログイン（ghtkn）",
            theme::dim(),
            cx.listener(|this, _, _, cx| {
                let account = this.account.id.clone();
                gh_agent::start_login(move |fin| {
                    // ログインできたら、止めていた読みを再開する
                    if fin == Some(true)
                        && let Some(h) = hub_of(&account)
                    {
                        let mut s = h.lock().unwrap();
                        for name in crate::config::Config::load()
                            .ok()
                            .and_then(|c| c.accounts.into_iter().find(|a| a.id == account))
                            .map(|a| a.github.names())
                            .unwrap_or_default()
                        {
                            s.cmds.push(HubCmd::Retry(name));
                        }
                    }
                });
                cx.notify();
            }),
        ));
        if v.auth
            .as_ref()
            .is_some_and(|a| a.hidden && a.done.is_none())
        {
            r = r.child(button(
                "gh-agent-auth-show",
                "ログインのダイアログを開く（コードを待っています）",
                theme::warn(),
                cx.listener(|_, _, _, cx| {
                    gh_agent::show_login();
                    cx.notify();
                }),
            ));
        }
        let mut col = div().flex().flex_col().child(r);
        if let Some(why) = v.gave_up {
            col = col.child(
                div()
                    .px_3()
                    .text_xs()
                    .text_color(theme::danger())
                    .child(why),
            );
        }
        Some(col.into_any_element())
    }

    /// unlock の窓・device flow の窓（窓全体を覆う）。
    pub(super) fn ghtkn_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let v = gh_agent::view().lock().unwrap().clone();
        let mut shade = theme::bg();
        shade.a = 0.6;
        let panel = |title: &str| {
            div()
                .id("gh-dialog")
                .w(px(520.))
                .p_4()
                .rounded_lg()
                .border_1()
                .border_color(theme::accent())
                .bg(theme::panel())
                .shadow_lg()
                .flex()
                .flex_col()
                .gap_2()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title.to_string()),
                )
        };
        let body = if let Some(a) = v.auth.as_ref().filter(|a| !a.hidden) {
            let app = a
                .app
                .as_deref()
                .map(|x| format!(" の {x}"))
                .unwrap_or_default();
            let mut p = panel(&if a.relogin {
                format!("GitHub にログインし直す（ghtkn{app}・revoke → auth）")
            } else {
                format!("GitHub にログイン（ghtkn{app}・device flow）")
            });
            if a.relogin {
                p = p.child(note(&format!(
                    "{}GitHub が組織の SSO（SAML）を理由にトークンを断り続けたため、古いトークンを ghtkn revoke で取り消して捨て、ghtkn auth で取り直します。revoke は GitHub の側でも取り消すので、同じ App のトークンを使うほかのツール（コンソールの gh など）も取り直しになります",
                    a.source
                        .as_deref()
                        .map(|s| format!("取得方法 {s}: "))
                        .unwrap_or_default()
                )));
                p = p.child(
                    div()
                        .text_color(match a.revoked {
                            Some(true) => theme::ok(),
                            Some(false) => theme::danger(),
                            None => theme::dim(),
                        })
                        .child(match a.revoked {
                            None => "1. 古いトークンを取り消しています（ghtkn revoke）…",
                            Some(true) => "1. 古いトークンを取り消しました（ghtkn revoke）",
                            Some(false) => "1. 古いトークンを取り消せませんでした（ghtkn revoke）",
                        }),
                );
            }
            match (&a.code, &a.done) {
                (_, Some((ok, msg))) => {
                    p = p.child(
                        div()
                            .text_color(if *ok { theme::ok() } else { theme::danger() })
                            .child(if *ok {
                                "ログインできました。止まっていた取得を再開し、PR を再取得します"
                                    .to_string()
                            } else {
                                format!("ログインできませんでした: {msg}")
                            }),
                    );
                }
                (Some(c), None) => {
                    let code = c.code.clone();
                    let url = c.url.clone();
                    let left = c.expires_at.map(|e| ((e - now_ms()) / 1000).max(0));
                    p = p
                        .child(note(if a.relogin {
                            "2. ブラウザで GitHub を開き、次のコードを入れて認可してください。ccc2 はブラウザを自動では開きません。通ったら自動で再取得します"
                        } else {
                            "ブラウザで GitHub を開き、次のコードを入れてください。ccc2 はブラウザを自動では開きません"
                        }))
                        .child(div().text_size(px(22.)).font_weight(FontWeight::SEMIBOLD).child(code.clone()))
                        .child(div().text_xs().text_color(theme::dim()).child(url.clone()))
                        .when_some(left, |d, s| d.child(note(&format!("残り {} 分 {} 秒", s / 60, s % 60))))
                        .child(
                            row()
                                .child(button("gh-auth-copy", "コードをコピー", theme::accent(), move |_, _, cx| {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(code.clone()))
                                }))
                                .child(button("gh-auth-open", "ブラウザで開く", theme::accent(), move |_, _, cx| cx.open_url(&url))),
                        );
                }
                (None, None) => {
                    p = p.child(note(if a.relogin && a.revoked.is_none() {
                        "ghtkn revoke の後に ghtkn auth を始めます…"
                    } else {
                        "ghtkn auth を始めています…"
                    }))
                }
            }
            if a.relogin && a.done.as_ref().is_none_or(|d| !d.0) {
                // 組織の SSO の認可（device flow の後に、組織の SSO の画面が出ることがある）
                p = p.child(note(match &a.sso_url {
                    Some(_) => "3. 組織の SSO の認可も要ります。コードを入れた後に、次の URL で組織の SSO を認可してください",
                    None => "3. 認可の途中で組織の SSO（SAML）の画面が出たら、そこで認可してください",
                }));
                if let Some(u) = a.sso_url.clone() {
                    let u2 = u.clone();
                    p = p
                        .child(div().text_xs().text_color(theme::dim()).child(u))
                        .child(row().child(button(
                            "gh-auth-sso",
                            "組織の SSO の認可を開く",
                            theme::accent(),
                            move |_, _, cx| cx.open_url(&u2),
                        )));
                }
            }
            let running = a.done.is_none();
            p.child(
                row()
                    .child(div().flex_1())
                    .when(running, |r| {
                        r.child(button(
                            "gh-auth-hide",
                            "隠す（続ける）",
                            theme::dim(),
                            cx.listener(|_, _, _, cx| {
                                gh_agent::hide_login();
                                cx.notify();
                            }),
                        ))
                    })
                    .child(button(
                        "gh-auth-close",
                        if running {
                            "キャンセル"
                        } else {
                            "閉じる"
                        },
                        theme::dim(),
                        cx.listener(|_, _, _, cx| {
                            gh_agent::cancel_login();
                            cx.notify();
                        }),
                    )),
            )
        } else if v.unlock_wanted {
            let first = v.agent == AgentState::Locked { initialized: false };
            let locked_out = v.unlock_fails >= gh_agent::UNLOCK_TRIES;
            let mut p = panel("ghtkn の agent の unlock")
                .child(note(if first {
                    "初めての unlock です。新しいパスフレーズを決めて 2 回入れてください（ghtkn のトークンの暗号化に使います）"
                } else {
                    "パスフレーズを入れてください。ccc2 は覚えません（pty で ghtkn に渡したらすぐ消します）"
                }))
                .child(div().flex().child(self.gh_in.pass.clone()))
                .when(first, |d| d.child(div().flex().child(self.gh_in.pass2.clone())));
            if let Some(e) = &v.unlock_error {
                p = p.child(div().text_color(theme::danger()).child(e.clone()));
            }
            p.child(
                row()
                    .child(div().flex_1())
                    .when(!locked_out, |r| {
                        r.child(button(
                            "gh-unlock-go",
                            if v.unlock_busy {
                                "unlock しています…"
                            } else {
                                "unlock"
                            },
                            theme::accent(),
                            cx.listener(move |this, _, _, cx| this.submit_unlock(first, cx)),
                        ))
                    })
                    .child(button(
                        "gh-unlock-later",
                        "後で",
                        theme::dim(),
                        cx.listener(|this, _, _, cx| {
                            this.gh_in.pass.update(cx, |i, cx| i.clear(cx));
                            this.gh_in.pass2.update(cx, |i, cx| i.clear(cx));
                            gh_agent::dismiss_unlock();
                            cx.notify();
                        }),
                    )),
            )
        } else {
            return None;
        };
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(shade)
                .child(body)
                .into_any_element(),
        )
    }

    fn submit_unlock(&mut self, first: bool, cx: &mut Context<Self>) {
        let mut pass = self.gh_in.pass.read(cx).text();
        let mut pass2 = self.gh_in.pass2.read(cx).text();
        self.gh_in.pass.update(cx, |i, cx| i.clear(cx));
        self.gh_in.pass2.update(cx, |i, cx| i.clear(cx));
        if pass.is_empty() || (first && pass != pass2) {
            ccc2_github::secret::wipe(&mut pass);
            ccc2_github::secret::wipe(&mut pass2);
            let v = gh_agent::view();
            v.lock().unwrap().unlock_error = Some(
                if first {
                    "2 つの欄が同じではありません"
                } else {
                    "パスフレーズを入れてください"
                }
                .into(),
            );
            cx.notify();
            return;
        }
        ccc2_github::secret::wipe(&mut pass2);
        let account = self.account.id.clone();
        gh_agent::unlock(pass, move || {
            if let Some(h) = hub_of(&account) {
                let names = crate::config::Config::load()
                    .ok()
                    .and_then(|c| c.accounts.into_iter().find(|a| a.id == account))
                    .map(|a| a.github.names())
                    .unwrap_or_default();
                let mut s = h.lock().unwrap();
                for n in names {
                    s.cmds.push(HubCmd::Retry(n));
                }
            }
        });
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 「コピー」: 写しを確かめて PNG にし、クリップボードの画像にする。写しが変わっていれば断る。
    #[test]
    fn copy_image_puts_a_png_on_the_clipboard_item() {
        let dir = tempfile::tempdir().unwrap();
        let b = Board::open(&dir.path().join("board.db")).unwrap();
        // JPEG（架空の 2×2 の画像）は PNG に直す
        let mut jpg = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(2, 2)
            .write_to(&mut jpg, image::ImageFormat::Jpeg)
            .unwrap();
        let src = dir.path().join("shot.jpg");
        std::fs::write(&src, jpg.into_inner()).unwrap();
        let a = b.store_asset(&src).unwrap();
        let item = copy_image(&b, &a).unwrap();
        match item.entries() {
            [gpui::ClipboardEntry::Image(img)] => {
                assert_eq!(img.format, gpui::ImageFormat::Png);
                assert!(img.bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
            }
            e => panic!("{e:?}"),
        }
        // PNG はそのまま
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(1, 1)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let png = png.into_inner();
        assert_eq!(clipboard_png("png", png.clone()).unwrap(), png);
        // 写しが書き換わっていたら写さない
        std::fs::write(b.asset_path(&a).unwrap(), b"\xFF\xD8\xFFother").unwrap();
        let e = copy_image(&b, &a).unwrap_err();
        assert!(e.contains("変わっています"), "{e}");
    }

    /// 承認の窓の「削除」: 押した下書きだけが送らないになり、窓に出す下書きから消える。送った下書きは消せない。
    #[test]
    fn delete_removes_only_that_draft_from_the_window() {
        let b = Board::open_in_memory().unwrap();
        let f = b
            .add_feature(&ccc2_board::NewFeature {
                repo: "/src/p".into(),
                name: "feat/a".into(),
                ..Default::default()
            })
            .unwrap();
        let add = |kind: DraftKind, body: &str| {
            b.add_pr_draft(&ccc2_board::NewPrDraft {
                feature_id: f.id,
                kind: Some(kind),
                thread_id: (kind == DraftKind::Reply).then_some(1),
                title: "t".into(),
                body: body.into(),
                author: "epic-1".into(),
                ..Default::default()
            })
            .unwrap()
            .id
        };
        let old = add(DraftKind::Comment, "古い");
        let new = add(DraftKind::Comment, "新しい");
        let reply = add(DraftKind::Reply, "返信");
        let create = add(DraftKind::Create, "説明");
        let ids = |b: &Board| {
            let all = b.list_pr_drafts(f.id).unwrap();
            let (c, r) = approval_drafts(&all);
            (c.map(|d| d.id), r.iter().map(|d| d.id).collect::<Vec<_>>())
        };
        assert_eq!(ids(&b), (Some(create), vec![old, new, reply]));
        b.withdraw_pr_draft(old, "人間が削除しました").unwrap();
        assert_eq!(ids(&b), (Some(create), vec![new, reply]));
        b.withdraw_pr_draft(create, "人間が削除しました").unwrap();
        assert_eq!(ids(&b), (None, vec![new, reply]));
        // 送った下書きは消せない（窓にも出ない）
        b.set_pr_draft_state(reply, DraftState::Sent, Some("https://example.invalid/1"))
            .unwrap();
        assert!(b.withdraw_pr_draft(reply, "人間が削除しました").is_err());
        assert_eq!(ids(&b), (None, vec![new]));
    }
}

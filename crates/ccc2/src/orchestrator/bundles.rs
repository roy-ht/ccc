//! Bundle の処理と、変更スタック・統合ツリーの読み直し。

use super::*;

impl Orchestrator {
    pub(super) fn process_bundles(&mut self) {
        let Ok(bundles) = self.board.list_bundles() else {
            return;
        };
        for b in bundles {
            let go =
                b.state == BundleState::Approved || (b.state == BundleState::Proposed && b.auto);
            if !go {
                continue;
            }
            let done = match b.mode {
                BundleMode::Pr => stack::build_bundle(&self.board, &b).map(|branch| {
                    (
                        BundleState::Created,
                        branch.clone(),
                        format!(
                            "Bundle #{}「{}」の PR 用ブランチ {branch} を作りました（リポジトリ {}）。push と PR の作成は、人間の許可を得てから行ってください。",
                            b.id, b.title, b.repo
                        ),
                    )
                }),
                BundleMode::Merge => stack::merge_bundle(&self.board, &b).map(|(branch, text)| {
                    (
                        BundleState::Merged,
                        branch,
                        format!(
                            "Bundle #{}「{}」を{text}（リポジトリ {}）。",
                            b.id, b.title, b.repo
                        ),
                    )
                }),
            };
            let (kind, body) = match done {
                Ok((state, branch, body)) => {
                    let _ = self
                        .board
                        .set_bundle_state(b.id, state, Some(&branch), Some(&body));
                    (MessageKind::Report, body)
                }
                Err(e) => {
                    let what = match b.mode {
                        BundleMode::Pr => "のブランチを作れませんでした",
                        BundleMode::Merge => "をマージできませんでした",
                    };
                    let body = format!(
                        "Bundle #{}「{}」{what}（理由: {}）: {}",
                        b.id,
                        b.title,
                        e.kind.label(),
                        e.text
                    );
                    let _ = self.board.fail_bundle(b.id, e.kind, &body);
                    (MessageKind::Failure, body)
                }
            };
            self.post(
                ccc_msg(None, kind, body)
                    .reference(format!("bundle:{}", b.id))
                    .notify(true),
            );
            self.shared().stack_rev += 1;
        }
    }

    /// 頼まれた統合ツリーの作り直し（Change の取り下げなど）。
    pub(super) fn rebuild_requested(&mut self) {
        match stack::rebuild_requested(&self.board) {
            Ok(repos) if repos.is_empty() => {}
            Ok(repos) => {
                for r in repos {
                    self.log(format!("{r} の統合ツリーを作り直しました"));
                }
                self.shared().stack_rev += 1;
            }
            Err(e) => self.log(format!("統合ツリーを作り直せません: {e}")),
        }
    }

    pub(super) fn check_merged(&mut self, force: bool) {
        if force {
            self.last_merge_check = None;
        }
        if !due(&mut self.last_merge_check, Duration::from_secs(60)) {
            return;
        }
        // 基準のブランチが進んでいたら統合ツリーを作り直す（マージの衝突と判定を食い違わせないため）
        match stack::rebuild_if_base_moved(&self.board) {
            Ok(repos) => {
                for r in repos {
                    self.log(format!(
                        "{r} の基準のブランチが進んだので、統合ツリーを作り直しました"
                    ));
                }
            }
            Err(e) => self.log(format!("統合ツリーを作り直せません: {e}")),
        }
        match stack::refresh_merged(&self.board) {
            Ok(msgs) => {
                for m in msgs {
                    self.log(m);
                }
            }
            Err(e) => self.log(format!("変更スタックを確かめられません: {e}")),
        }
        // PR 用ブランチがあとから基準のブランチに入った Bundle をマージ済みにする（Main session への知らせは中で行う）
        match stack::refresh_merged_bundles(&self.board) {
            Ok(done) => {
                for e in done.errors {
                    self.log(e);
                }
                for (_, text) in done.merged {
                    self.log(text);
                }
            }
            Err(e) => self.log(format!("PR 用ブランチを確かめられません: {e}")),
        }
        self.shared().stack_rev += 1;
    }
}

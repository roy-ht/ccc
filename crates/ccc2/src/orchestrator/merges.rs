//! 閉じた Epic の成果の自動のマージと、フィーチャーブランチの載せ替え・マージの検知（specs/ccc2/feature-branches.md）。

use super::*;

impl Orchestrator {
    /// マージの順番待ちを進め、頼まれた載せ替えを行う（数秒ごと）。
    pub(super) fn process_merges(&mut self) {
        // 今あるデータからの移り（起動の直後と、その後 1 分ごと。知らない当て先の名前を持った Epic を拾う）
        if due(&mut self.last_adopt, Duration::from_secs(60)) {
            for t in stack::adopt_features(&self.board) {
                self.log(t);
            }
        }
        let mut changed = false;
        // 頼まれた載せ替え
        if let Ok(reqs) = self.board.list_meta(ccc2_mcp::features::RESTACK_REQUEST) {
            for (key, _) in reqs {
                let id = key[ccc2_mcp::features::RESTACK_REQUEST.len()..].parse::<i64>();
                let Ok(f) = id
                    .map_err(|e| e.to_string())
                    .and_then(|id| self.board.get_feature(id).map_err(|e| e.to_string()))
                else {
                    let _ = self.board.delete_meta(&key);
                    continue;
                };
                // base を GitHub の最新にしてから載せ替える（docs/ccc2-base-sync.md）
                use ccc2_mcp::base_sync::{BeforeRestack, before_restack};
                // 直しの Epic の結果が残っていれば（作業ディレクトリが空くのを待っている）、取ってこずにそれを入れる
                let pending = ccc2_mcp::features::pending_result(&self.board, f.id).is_some();
                let decided = if pending {
                    BeforeRestack::Go(None)
                } else {
                    before_restack(&self.board, &f, ccc2_board::now_ms())
                };
                let note = match decided {
                    BeforeRestack::Wait => continue,
                    BeforeRestack::Hold(text) => {
                        let _ = self.board.delete_meta(&key);
                        self.post(
                            ccc_msg(None, MessageKind::Decision, text)
                                .reference(format!("feature:{}", f.id))
                                .notify(true),
                        );
                        changed = true;
                        continue;
                    }
                    BeforeRestack::Go(n) => n,
                };
                match ccc2_mcp::features::restack_noted(&self.board, &f, note.as_deref()) {
                    Ok(r) => {
                        for t in &r.texts {
                            self.log(t.clone());
                        }
                        if !r.retry {
                            let _ = self.board.delete_meta(&key);
                        }
                    }
                    Err(e) => {
                        let _ = self.board.delete_meta(&key);
                        self.post(
                            ccc_msg(
                                None,
                                MessageKind::Failure,
                                format!("{} を載せ替えられませんでした: {e}", f.name),
                            )
                            .reference(format!("feature:{}", f.id))
                            .notify(true),
                        );
                    }
                }
                changed = true;
            }
        }
        let texts = stack::process_merge_queue(&self.board, &self.paths, &mut self.merges);
        changed |= !texts.is_empty();
        for t in texts {
            self.log(t);
        }
        if changed {
            self.shared().stack_rev += 1;
        }
    }

    /// ccc2 の外で当て先に入った成果と、PR がマージされたようなレビュー待ちのブランチを確かめる（1 分ごと）。
    pub(super) fn check_merged(&mut self, force: bool) {
        if force {
            self.last_merge_check = None;
            self.last_adopt = None;
        }
        if !due(&mut self.last_merge_check, Duration::from_secs(60)) {
            return;
        }
        match stack::refresh_merged(&self.board) {
            Ok(msgs) => {
                for m in msgs {
                    self.log(m);
                }
            }
            Err(e) => self.log(format!("マージの状況を確かめられません: {e}")),
        }
        match ccc2_mcp::features::detect_merged(&self.board) {
            Ok(msgs) => {
                for m in msgs {
                    self.log(m);
                }
            }
            Err(e) => self.log(format!("フィーチャーブランチを確かめられません: {e}")),
        }
        self.shared().stack_rev += 1;
    }
}

//! 動いている実行基盤の core が、同梱の ccc2-runtime と違うビルドなら入れ替える
//! （アプリを作り直して起動し直したとき。docs/ccc2-long-lived-processes.md 2 章）。
//!
//! - つなぐとき（`connect`）に core の `server.status` の印と、同梱の ccc2-runtime のファイルの印を比べる
//! - 違えば（印の無い古い core も）`ccc2-runtime server restart` で起動し直す。端末は holder に預けたまま動き続け、
//!   新しい core が引き継ぐ（端末は終わらないので、#244 の自動の起こし直しは働かない）。取りこぼした出来事は
//!   つないだ後の取り直し（`resync`）で拾う
//! - 同梱のものが置き換わったばかり（15 秒）なら、つないだまま待って確かめ直す
//! - 同じ同梱の印に対しては 1 回だけ試す（入れ替えても印が合わなければ、理由を出して今の core を使う）
//! - holder とのやり取りのバージョンが違う（落とさずに入れ替えられない）なら入れ替えず、理由と手順を出す
//! - 結果はログ・ヘッダー（`Shared::runtime_note`）・実行基盤の置き場所の `replaced.json` に残す

use super::*;
use ccc2_rt::Freshness;
use std::time::SystemTime;

/// 入れ替えられないときに人間に示す手順。
pub(crate) const RUNTIME_REPLACE_HINT: &str = "動いているエージェントの区切りを待って「ccc2 と動いているエージェントをすべて終了」を選び、ccc2 を開き直すと、同梱の実行基盤で起動します";

/// 確かめ直す間隔（同梱のものが置き換わったばかりで待っているとき）。
const RECHECK_EVERY: Duration = Duration::from_secs(5);

/// ヘッダーに出す、実行基盤の入れ替えの知らせ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeNote {
    /// 気をつけてほしい（入れ替えられなかった）
    pub warn: bool,
    /// ヘッダーに出す短い文
    pub short: String,
    /// 詳しい文（ログと同じ）
    pub text: String,
}

#[derive(Default)]
pub(super) struct RtBuildWatch {
    /// 入れ替えを試したときの同梱の印（同じ印に対しては試し直さない。アプリを作り直すとまた試す）
    tried_for: Option<String>,
    /// 同梱のものが置き換わったばかりで、確かめ直すのを待っている
    recheck: bool,
    last_recheck: Option<Instant>,
    /// 最後にログに出した判断（同じことを何度も出さない）
    logged: Option<String>,
}

/// 判断の結果、どうするか（テストのため切り離す）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum BuildAction {
    /// 何もしない（`recheck` なら後で確かめ直す）
    Keep { recheck: bool },
    /// 入れ替える（理由）
    Replace(String),
    /// 入れ替えずに知らせる（ログの文。同じ文は 1 回だけ出す）
    Tell(RuntimeNote),
}

/// 比べた結果（`freshness`）と、試した印から、どうするかを決める。
pub(super) fn build_action(
    f: Freshness,
    bundled: Option<&str>,
    tried: Option<&str>,
) -> BuildAction {
    match f {
        Freshness::Current => BuildAction::Keep { recheck: false },
        Freshness::Settling => BuildAction::Keep { recheck: true },
        Freshness::Stale(why) if tried.is_none() || tried != bundled => BuildAction::Replace(why),
        Freshness::Stale(why) => BuildAction::Tell(RuntimeNote {
            warn: true,
            short: "古いビルドのまま".into(),
            text: format!(
                "実行基盤を入れ替えましたが、まだ同梱の ccc2-runtime と違うビルドです（{why}）。今の実行基盤を使い続けます。{RUNTIME_REPLACE_HINT}"
            ),
        }),
        Freshness::Blocked(why) => BuildAction::Tell(RuntimeNote {
            warn: true,
            short: "古いビルドのまま（入れ替えられません）".into(),
            text: format!(
                "実行基盤が同梱の ccc2-runtime と違うビルドですが、入れ替えません: {why}。今の実行基盤を使い続けます。{RUNTIME_REPLACE_HINT}"
            ),
        }),
        Freshness::Unknown(why) => BuildAction::Tell(RuntimeNote {
            warn: false,
            short: "ビルドを確かめられません".into(),
            text: format!(
                "同梱の ccc2-runtime のビルドを確かめられないため、動いている実行基盤を入れ替えるかを判断しません（{why}）"
            ),
        }),
    }
}

/// 入れ替えた（または試した）記録（実行基盤の置き場所の `replaced.json`）。
#[derive(Debug, serde::Serialize)]
struct Replaced<'a> {
    at: i64,
    ok: bool,
    reason: &'a str,
    from_pid: u32,
    from_build: Option<&'a str>,
    to_pid: Option<u32>,
    to_build: Option<&'a str>,
    bundled: &'a str,
    /// 入れ替えの前に動いていた端末の数と、後の数
    live_before: usize,
    live_after: Option<usize>,
    error: Option<&'a str>,
}

/// 入れ替えたときの知らせ（ログとヘッダー）。
pub(super) fn replaced_note(
    before: &ccc2_rt::ServerStatus,
    after: &ccc2_rt::ServerStatus,
) -> RuntimeNote {
    let lost = before.live.saturating_sub(after.live);
    RuntimeNote {
        warn: lost > 0,
        short: "入れ替えました".into(),
        text: format!(
            "実行基盤を入れ替えました（core の pid {} → {}、動いている端末 {} → {} 個）{}",
            before.pid,
            after.pid,
            before.live,
            after.live,
            if lost > 0 {
                "。入れ替えの間に終わった端末があります（終わり方は端末ごとの記録を見てください）"
            } else {
                ""
            }
        ),
    }
}

/// 入れ替えに失敗したときの知らせ（理由・記録の場所・手順）。
pub(super) fn failed_note(error: &str, log: &std::path::Path) -> RuntimeNote {
    RuntimeNote {
        warn: true,
        short: "入れ替えに失敗".into(),
        text: format!(
            "実行基盤を入れ替えられませんでした: {error}（記録: {}）。{RUNTIME_REPLACE_HINT}",
            log.display()
        ),
    }
}

impl Orchestrator {
    /// つないだ core（`c`）が同梱のものと違うビルドなら入れ替え、使うクライアントと、入れ替えを試したかを返す。
    /// 入れ替えに失敗したら、つなぎ直したもの（起動し直しが途中で終わっていれば起動したもの）を返す。
    pub(super) fn refresh_runtime(&mut self, c: Client) -> Result<(Client, bool), String> {
        let status = match c.server_status() {
            Ok(s) => s,
            Err(e) => {
                self.tell_build(RuntimeNote {
                    warn: false,
                    short: "ビルドを確かめられません".into(),
                    text: format!("実行基盤の状態を読めないため、入れ替えるかを判断しません: {e}"),
                });
                return Ok((c, false));
            }
        };
        let bundled = self.runtime.bundled_build();
        let f = ccc2_rt::freshness(
            &status,
            bundled.as_ref().map_err(String::as_str),
            SystemTime::now(),
        );
        let bundled_id = bundled.as_ref().ok().map(|b| b.id.clone());
        match build_action(f, bundled_id.as_deref(), self.rt_build.tried_for.as_deref()) {
            BuildAction::Keep { recheck } => {
                if recheck && !self.rt_build.recheck {
                    self.log("同梱の ccc2-runtime が置き換わったばかりなので、書き終わるのを待ってから実行基盤のビルドを確かめます");
                }
                self.rt_build.recheck = recheck;
                Ok((c, false))
            }
            BuildAction::Tell(note) => {
                self.rt_build.recheck = false;
                self.tell_build(note);
                Ok((c, false))
            }
            BuildAction::Replace(why) => {
                self.rt_build.recheck = false;
                let bundled_id = bundled_id.unwrap_or_default();
                self.rt_build.tried_for = Some(bundled_id.clone());
                self.log(format!(
                    "実行基盤を同梱の ccc2-runtime に入れ替えます（{why}）。動いている端末 {} 個は holder に預けたまま引き継ぎます",
                    status.live
                ));
                drop(c);
                self.replace_runtime(&status, &why, &bundled_id)
                    .map(|c| (c, true))
            }
        }
    }

    fn replace_runtime(
        &mut self,
        before: &ccc2_rt::ServerStatus,
        why: &str,
        bundled: &str,
    ) -> Result<Client, String> {
        let result = self
            .runtime
            .replace()
            .and_then(|c| c.server_status().map(|s| (c, s)).map_err(|e| e.to_string()));
        let mut record = Replaced {
            at: now_ms(),
            ok: false,
            reason: why,
            from_pid: before.pid,
            from_build: before.build.as_deref(),
            to_pid: None,
            to_build: None,
            bundled,
            live_before: before.live,
            live_after: None,
            error: None,
        };
        match result {
            Ok((c, after)) => {
                record.ok = true;
                record.to_pid = Some(after.pid);
                record.to_build = after.build.as_deref();
                record.live_after = Some(after.live);
                self.write_replaced(&record);
                let note = replaced_note(before, &after);
                self.set_build_note(note.clone());
                self.log(note.text);
                Ok(c)
            }
            Err(e) => {
                record.error = Some(&e);
                self.write_replaced(&record);
                let log = self.runtime.home.join("restart.log");
                self.tell_build(failed_note(&e, &log));
                // 古い core が残っていればそれに、止まっていれば同梱のもので起動してつなぐ
                self.runtime.ensure_started()
            }
        }
    }

    /// 置き換わったばかりで待っていたら、確かめ直す（つないだ後に。入れ替えるならつなぎ直す）。
    pub(super) fn recheck_runtime_build(&mut self) {
        if !self.rt_build.recheck || self.client.is_none() {
            return;
        }
        if !due(&mut self.rt_build.last_recheck, RECHECK_EVERY) {
            return;
        }
        let Some(c) = self.runtime.probe() else {
            return;
        };
        match self.refresh_runtime(c) {
            // 入れ替えたので、出来事の購読と状態をつなぎ直す（前の購読の切れ目は無視する）
            Ok((c, true)) => self.use_replaced_client(c),
            Ok((_, false)) => {}
            Err(e) => self.drop_client(&e),
        }
    }

    fn use_replaced_client(&mut self, c: Client) {
        let c = Arc::new(c);
        self.client = Some(c);
        self.events_epoch += 1;
        self.spawn_events();
        self.resync();
    }

    /// 入れ替えずに知らせる（同じ文は 1 回だけログに出す）。
    fn tell_build(&mut self, note: RuntimeNote) {
        if self.rt_build.logged.as_deref() != Some(note.text.as_str()) {
            self.rt_build.logged = Some(note.text.clone());
            self.log(format!("実行基盤: {}", note.text));
        }
        self.set_build_note(note);
    }

    fn set_build_note(&mut self, note: RuntimeNote) {
        self.shared().runtime_note = Some(note);
    }

    fn write_replaced(&mut self, r: &Replaced<'_>) {
        let path = self.runtime.home.join("replaced.json");
        let body = serde_json::to_string_pretty(r).unwrap_or_default();
        if let Err(e) = ccc2_perm::write(&path, body) {
            self.log(format!("{} を書けません: {e}", path.display()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::runtime::{AgentEnd, apply_list};
    use super::*;
    use ccc2_rt::{RunRequest, Runtime};

    #[test]
    fn same_or_settling_build_keeps_the_core() {
        assert_eq!(
            build_action(Freshness::Current, Some("a"), None),
            BuildAction::Keep { recheck: false }
        );
        assert_eq!(
            build_action(Freshness::Settling, Some("a"), None),
            BuildAction::Keep { recheck: true }
        );
    }

    /// 違うビルドなら入れ替える。同じ同梱の印に対しては 1 回だけで、2 回目は理由と手順を出す。
    /// アプリを作り直す（同梱の印が変わる）と、また試す
    #[test]
    fn a_stale_core_is_replaced_once_per_bundled_build() {
        let stale = || Freshness::Stale("違う".into());
        assert_eq!(
            build_action(stale(), Some("a"), None),
            BuildAction::Replace("違う".into())
        );
        let BuildAction::Tell(n) = build_action(stale(), Some("a"), Some("a")) else {
            panic!("同じ印に対しては試し直さない");
        };
        assert!(n.warn && n.text.contains(RUNTIME_REPLACE_HINT), "{n:?}");
        assert_eq!(
            build_action(stale(), Some("b"), Some("a")),
            BuildAction::Replace("違う".into())
        );
    }

    /// 落とさずに入れ替えられないときは、入れ替えずに理由と手順を出す
    #[test]
    fn a_core_that_cannot_be_replaced_safely_is_kept_with_the_reason() {
        let BuildAction::Tell(n) =
            build_action(Freshness::Blocked("holder が違う".into()), Some("a"), None)
        else {
            panic!("入れ替えない");
        };
        assert!(n.warn);
        assert!(n.text.contains("holder が違う") && n.text.contains(RUNTIME_REPLACE_HINT));
        assert!(n.short.contains("入れ替えられません"));
        let BuildAction::Tell(n) = build_action(Freshness::Unknown("無い".into()), None, None)
        else {
            panic!("判断しない");
        };
        assert!(!n.warn && n.text.contains("無い"));
    }

    #[test]
    fn the_notes_tell_what_happened_and_what_to_do() {
        let st = |pid, live| ccc2_rt::ServerStatus {
            pid,
            live,
            ..Default::default()
        };
        let n = replaced_note(&st(10, 2), &st(20, 2));
        assert!(!n.warn);
        assert_eq!(n.short, "入れ替えました");
        assert!(
            n.text.contains("pid 10 → 20") && n.text.contains("2 → 2 個"),
            "{}",
            n.text
        );
        // 入れ替えの間に端末が減ったら気をつけてもらう
        let n = replaced_note(&st(10, 2), &st(20, 1));
        assert!(n.warn && n.text.contains("終わった端末"), "{}", n.text);
        let n = failed_note("止まりません", std::path::Path::new("/x/rt/restart.log"));
        assert!(n.warn);
        assert!(n.text.contains("止まりません") && n.text.contains("/x/rt/restart.log"));
        assert!(n.text.contains(RUNTIME_REPLACE_HINT));
    }

    fn runtime_bin() -> Option<std::path::PathBuf> {
        if let Some(p) = std::env::var_os("CCC2_RUNTIME_BIN") {
            return Some(p.into());
        }
        let exe = std::env::current_exe().ok()?;
        let p = exe.parent()?.parent()?.join("ccc2-runtime");
        p.is_file().then_some(p)
    }

    /// 偽の実行基盤で、古いビルドの core を入れ替えても、取り直し（apply_list）で Epic Agent が終わったと
    /// みなさない（#244 の自動の起こし直しが働かない）ことを確かめる。ccc2-runtime が無い・一時ディレクトリの
    /// パスが unix socket に長すぎるときは飛ばす
    #[test]
    fn replacing_the_core_does_not_end_the_agents_on_resync() {
        let Some(bin) = runtime_bin() else {
            eprintln!("ccc2-runtime が無いので飛ばします");
            return;
        };
        let home = std::env::temp_dir().join(format!("ro{}", std::process::id()));
        if home.join("core.holder.12345678.sock").as_os_str().len() > 100 {
            eprintln!(
                "一時ディレクトリのパスが長いので飛ばします: {}",
                home.display()
            );
            return;
        }
        std::fs::create_dir_all(home.join("bin")).unwrap();
        let copy = home.join("bin").join("ccc2-runtime");
        let install = |dst: &std::path::Path| {
            let tmp = dst.with_extension("new");
            std::fs::copy(&bin, &tmp).unwrap();
            std::fs::rename(&tmp, dst).unwrap();
        };
        install(&copy);
        let rt = Runtime::new(copy.clone(), home.clone(), "ro");
        let result = std::panic::catch_unwind(|| {
            let c = rt.ensure_started().unwrap();
            c.run(&RunRequest {
                argv: vec![
                    "/bin/sh".into(),
                    "-c".into(),
                    r"printf '\033]7501;state=working\033\\'; exec sleep 300".into(),
                ],
                name: Some("epic-7".into()),
                no_parent: true,
                ..Default::default()
            })
            .unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            while !c.get("epic-7").is_ok_and(|t| t.status.is_some()) {
                assert!(Instant::now() < deadline, "偽のエージェントが動き出さない");
                std::thread::sleep(Duration::from_millis(50));
            }
            let (mut agents, mut names, mut screens) =
                (HashMap::new(), HashMap::new(), HashMap::new());
            apply_list(&mut agents, &mut names, &mut screens, c.list().unwrap());
            let before = c.server_status().unwrap();
            // アプリを作り直す
            std::thread::sleep(Duration::from_millis(1100));
            install(&copy);
            let bundled = rt.bundled_build().unwrap();
            let later = SystemTime::now() + ccc2_rt::SETTLE + Duration::from_secs(1);
            let f = ccc2_rt::freshness(&before, Ok(&bundled), later);
            let BuildAction::Replace(_) = build_action(f, Some(&bundled.id), None) else {
                panic!("入れ替える");
            };
            let c2 = rt.replace().unwrap();
            // つないだ後の取り直しで、変わったもの・終わったものが無い
            let changes = apply_list(&mut agents, &mut names, &mut screens, c2.list().unwrap());
            assert!(changes.ended.is_empty(), "{changes:?}");
            assert!(changes.status.is_empty(), "{changes:?}");
            let a = &agents["epic-7"];
            assert!(a.live);
            assert_eq!(a.status.as_ref().map(|s| s.state.as_str()), Some("working"));
            assert_eq!(AgentEnd::of(a.exit.as_ref()), AgentEnd::Unknown);
            assert!(
                a.exit.is_none(),
                "終わり方が付いていない（自動の起こし直しの対象にならない）"
            );
        });
        let _ = rt.stop();
        let _ = std::fs::remove_dir_all(&home);
        if let Err(e) = result {
            std::panic::resume_unwind(e);
        }
    }
}

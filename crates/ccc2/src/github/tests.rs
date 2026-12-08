//! GitHub 連携の ccc2 本体の側の試験（録画した応答・偽の gh・偽の push。実際の GitHub には触らない）。

use super::*;
use ccc2_board::github::{GH_CREATE, GH_REFRESH, GH_SEND};
use ccc2_github::http::{Method, Recorded, Response};
use ccc2_github::source::Output;
use std::time::Duration;

pub(super) const TOKEN: &str = "gho_HUBSECREThubsecret1234567890";

pub(super) struct FakeGh {
    pub(super) calls: Mutex<u32>,
    pub(super) fail: bool,
}

impl Exec for FakeGh {
    fn run(
        &self,
        argv: &[String],
        _e: &[(String, String)],
        _s: Option<&str>,
        _t: Duration,
    ) -> std::io::Result<Output> {
        *self.calls.lock().unwrap() += 1;
        assert_eq!(argv[0], "gh");
        Ok(if self.fail {
            Output {
                code: Some(1),
                stdout: String::new(),
                stderr: "You are not logged into any GitHub hosts. Run gh auth login".into(),
            }
        } else {
            Output {
                code: Some(0),
                stdout: format!("{TOKEN}\n"),
                stderr: String::new(),
            }
        })
    }
}

#[derive(Default)]
pub(super) struct FakePush {
    pub(super) pushes: Mutex<Vec<PushSpec>>,
    pub(super) head: Mutex<Option<String>>,
    /// fetch の元にする手元のリポジトリ（偽物の GitHub。`refs/pull/<n>/head` を置いておく）
    pub(super) remote: Mutex<Option<std::path::PathBuf>>,
    pub(super) fetches: Mutex<Vec<FetchSpec>>,
}

impl Pusher for FakePush {
    fn push(&self, token: &Token, spec: &PushSpec) -> Result<String, String> {
        assert_eq!(token.secret(), TOKEN);
        self.pushes.lock().unwrap().push(spec.clone());
        Ok("ok".into())
    }
    fn fetch(&self, token: &Token, spec: &FetchSpec) -> Result<String, String> {
        assert_eq!(token.secret(), TOKEN);
        self.fetches.lock().unwrap().push(spec.clone());
        let remote = self.remote.lock().unwrap().clone().ok_or("remote が無い")?;
        let mut args = vec![
            "fetch".to_string(),
            "--no-tags".into(),
            remote.display().to_string(),
        ];
        args.extend(spec.refspecs.iter().cloned());
        let o = ccc2_stack::local_git(&spec.dir)
            .args(&args)
            .output()
            .map_err(|e| e.to_string())?;
        if o.status.success() {
            Ok("ok".into())
        } else {
            Err(String::from_utf8_lossy(&o.stderr).to_string())
        }
    }
    fn head(&self, _d: &std::path::Path, _b: &str) -> Option<String> {
        self.head.lock().unwrap().clone()
    }
}

/// ログインし直しの口（試験では何もしない）。
pub(super) struct NoRelogin;
impl Relogin for NoRelogin {
    fn start(&self, _: &str, _: Option<&str>, _: Option<&str>, _: HubRef) -> bool {
        panic!("ログインし直しを始めないはず")
    }
}

pub(super) struct NoSecrets;
impl SecretReader for NoSecrets {
    fn get(&self, _: &str) -> Result<Option<String>, String> {
        Ok(None)
    }
}

struct T {
    hub: Hub,
    rec: Arc<Recorded>,
    push: Arc<FakePush>,
    pid: i64,
    fid: i64,
    _dir: tempfile::TempDir,
}

fn setup(g: GithubSettings, state: FeatureState, fail_login: bool) -> T {
    let dir = tempfile::tempdir().unwrap();
    let board = Board::open(&dir.path().join("board.db")).unwrap();
    let p = board
        .create_project(&NewProject {
            name: "p".into(),
            dir: "/src/p".into(),
            ..Default::default()
        })
        .unwrap();
    let trunk = board
        .add_feature(&NewFeature {
            project_id: Some(p.id),
            repo: "/src/p".into(),
            name: "main".into(),
            kind: Some(FeatureKind::Trunk),
            ..Default::default()
        })
        .unwrap();
    let f = board
        .add_feature(&NewFeature {
            project_id: Some(p.id),
            repo: "/src/p".into(),
            name: "feat/a".into(),
            parent_id: Some(trunk.id),
            ..Default::default()
        })
        .unwrap();
    board
        .set_feature_pr(
            f.id,
            Some("https://github.com/example-org/example-repo/pull/19"),
            Some(19),
        )
        .unwrap();
    if state != FeatureState::Open {
        board
            .set_feature_state(f.id, state, Some("abc123"))
            .unwrap();
    }
    board.set_project_github(p.id, &g).unwrap();
    let rec = Arc::new(Recorded::new());
    let push = Arc::new(FakePush::default());
    let env = Env {
        transport: rec.clone(),
        exec: Arc::new(FakeGh {
            calls: Mutex::new(0),
            fail: fail_login,
        }),
        secrets: Arc::new(NoSecrets),
        var: Arc::new(|_: &str| None),
        pusher: push.clone(),
        relogin: Arc::new(NoRelogin),
        gap_ms: 0,
    };
    let hub = Hub::new(board, GithubAccount::default(), env, Default::default());
    T {
        hub,
        rec,
        push,
        pid: p.id,
        fid: f.id,
        _dir: dir,
    }
}

fn on(f: impl FnOnce(&mut GithubSettings)) -> GithubSettings {
    let mut g = GithubSettings {
        enabled: true,
        repo: "example-org/example-repo".into(),
        ..Default::default()
    };
    f(&mut g);
    g
}

const BASE: &str = "https://api.github.com/repos/example-org/example-repo";
const PR: &str = r#"{"number":19,"state":"open","merged":false,"title":"A","html_url":"https://github.com/example-org/example-repo/pull/19","head":{"ref":"feat/a","sha":"abc123"},"base":{"ref":"main"},"user":{"login":"alice"}}"#;
const THREADS: &str = r#"{"data":{"repository":{"pullRequest":{"reviewThreads":{"pageInfo":{"hasNextPage":false},"nodes":[
 {"id":"PRRT_1","isResolved":false,"isOutdated":false,"path":"src/a.rs","line":10,"viewerCanReply":true,"viewerCanResolve":true,
  "comments":{"nodes":[{"databaseId":1001,"author":{"login":"reviewer"},"body":"直して","createdAt":"2026-11-26T00:00:00Z","diffHunk":"@@"}]}}]}}}}}"#;

const REVIEWS: &str = r#"[{"id":1,"user":{"login":"reviewer"},"state":"CHANGES_REQUESTED","body":"見て","submitted_at":""}]"#;
const NO_THREADS: &str = r#"{"data":{"repository":{"pullRequest":{"reviewThreads":{"pageInfo":{"hasNextPage":false},"nodes":[]}}}}}"#;

/// 1 回の読み（REST 4 本 + GraphQL）の応答を足す。
fn full_read(rec: &Recorded, pr: &str) {
    full_read_with(rec, pr, REVIEWS, THREADS);
}

/// レビューとスレッドを選んで、1 回の読みの応答を足す。
fn full_read_with(rec: &Recorded, pr: &str, reviews: &str, threads: &str) {
    rec.reply(
        Method::Get,
        &format!("{BASE}/pulls/19"),
        Response::json(200, pr, &[("ETag", "\"p\"")]),
    );
    rec.reply(
        Method::Get,
        &format!("{BASE}/pulls/19/reviews?per_page=100"),
        Response::json(200, reviews, &[("ETag", "\"r\"")]),
    );
    rec.reply(
        Method::Get,
        &format!("{BASE}/pulls/19/comments?per_page=100"),
        Response::json(200, "[]", &[("ETag", "\"c\"")]),
    );
    rec.reply(
        Method::Get,
        &format!("{BASE}/issues/19/comments?per_page=100"),
        Response::json(200, "[]", &[("ETag", "\"i\"")]),
    );
    rec.reply(
        Method::Post,
        "https://api.github.com/graphql",
        Response::json(200, threads, &[]),
    );
}

fn not_modified(rec: &Recorded) {
    for u in [
        "/pulls/19",
        "/pulls/19/reviews?per_page=100",
        "/pulls/19/comments?per_page=100",
        "/issues/19/comments?per_page=100",
    ] {
        rec.reply(
            Method::Get,
            &format!("{BASE}{u}"),
            Response::json(304, "", &[]),
        );
    }
}

fn messages(hub: &Hub) -> Vec<Message> {
    hub.board.messages_after(0, 10_000).unwrap()
}

/// トークンが Task Board のどこにも書かれていない。
fn assert_no_token(hub: &Hub) {
    for m in messages(hub) {
        assert!(!m.body.contains("HUBSECRET"), "{}", m.body);
    }
    for (k, v) in hub.board.list_meta("").unwrap() {
        assert!(!v.contains("HUBSECRET"), "{k}: {v}");
    }
}

#[test]
fn nothing_is_read_unless_enabled_or_asked() {
    let mut t = setup(
        GithubSettings {
            repo: "example-org/example-repo".into(),
            ..Default::default()
        },
        FeatureState::InReview,
        false,
    );
    t.hub.tick(1_000_000);
    assert!(t.rec.sent().is_empty());
    // 入れても polling が切なら読まない
    t.hub.board.set_project_github(t.pid, &on(|_| {})).unwrap();
    t.hub.tick(1_000_000);
    assert!(t.rec.sent().is_empty());
}

#[test]
fn refresh_request_reads_and_tells_main() {
    let mut t = setup(on(|_| {}), FeatureState::InReview, false);
    full_read(&t.rec, PR);
    t.hub
        .board
        .set_meta(&format!("{GH_REFRESH}{}", t.fid), "1")
        .unwrap();
    t.hub.tick(1_000_000);
    assert_eq!(t.rec.sent().len(), 5);
    assert!(
        t.hub
            .board
            .get_meta(&format!("{GH_REFRESH}{}", t.fid))
            .unwrap()
            .is_none()
    );
    let r = t.hub.board.pr_read(t.fid).unwrap().unwrap();
    assert_eq!((r.number, r.head_sha.as_str()), (19, "abc123"));
    let th = t.hub.board.pr_threads(t.fid).unwrap();
    assert_eq!(th.len(), 1);
    let last = messages(&t.hub).pop().unwrap();
    assert!(
        last.notify_main > 0 && last.body.contains("未解決 1 件・新しい 1 件"),
        "{}",
        last.body
    );
    assert!(
        t.hub
            .board
            .get_meta("github.source:default")
            .unwrap()
            .unwrap()
            .contains("OAuth")
    );
    assert_no_token(&t.hub);
    assert_eq!(t.rec.writes(), 0);
}

#[test]
fn polling_uses_etags_and_tells_new_reviews_once() {
    let mut t = setup(
        on(|g| {
            g.polling = true;
            g.auto_review_fix = true;
        }),
        FeatureState::InReview,
        false,
    );
    full_read(&t.rec, PR);
    t.hub.tick(1_000_000);
    let n1 = messages(&t.hub).len();
    let last = messages(&t.hub).pop().unwrap();
    assert!(
        last.body.contains("新しいレビュー")
            && last.body.contains("review_fix=true")
            && last.body.contains("pr_threads=["),
        "{}",
        last.body
    );
    // 間隔の前は読まない
    t.hub.tick(1_030_000);
    assert_eq!(t.rec.sent().len(), 5);
    // 間隔の後: 304 なら GraphQL は読まず、知らせない
    not_modified(&t.rec);
    t.hub.tick(1_061_000);
    let sent = t.rec.sent();
    assert_eq!(sent.len(), 9);
    assert!(
        sent[5..]
            .iter()
            .all(|s| s.if_none_match.is_some() && s.method == Method::Get)
    );
    assert_eq!(messages(&t.hub).len(), n1);
    assert_no_token(&t.hub);
}

#[test]
fn refresh_shows_body_only_approval() {
    // 例は架空のもの: 行のスレッドの無い、本文だけの承認（LGTM）
    let mut t = setup(on(|_| {}), FeatureState::InReview, false);
    let reviews = r#"[{"id":7,"user":{"login":"reviewer"},"state":"APPROVED","body":"LGTM","submitted_at":"2026-11-27T00:00:00Z"}]"#;
    full_read_with(&t.rec, PR, reviews, NO_THREADS);
    t.hub
        .board
        .set_meta(&format!("{GH_REFRESH}{}", t.fid), "1")
        .unwrap();
    t.hub.tick(1_000_000);
    let last = messages(&t.hub).pop().unwrap();
    assert!(
        last.body
            .contains("判定: reviewer 承認・未解決 0 件・新しい 0 件")
            && last.body.contains("新しいレビュー: reviewer 承認「LGTM」"),
        "{}",
        last.body
    );
}

#[test]
fn polling_tells_body_only_change_request_and_later_approval() {
    let mut t = setup(
        on(|g| {
            g.polling = true;
            g.auto_review_fix = true;
        }),
        FeatureState::InReview,
        false,
    );
    // 例は架空のもの: 本文だけの変更の求め（行のスレッドは無い）
    let cr = r#"[{"id":7,"user":{"login":"reviewer"},"state":"CHANGES_REQUESTED","body":"名前を変えてください\n理由は…","submitted_at":"2026-11-27T00:00:00Z"}]"#;
    full_read_with(&t.rec, PR, cr, NO_THREADS);
    t.hub.tick(1_000_000);
    let last = messages(&t.hub).pop().unwrap();
    assert!(
        last.notify_main > 0
            && last.body.contains("判定: reviewer 変更を求める")
            && last.body.contains("「名前を変えてください 理由は…」")
            && last.body.contains("直す指摘があります")
            && last.body.contains("本文だけ")
            && last.body.contains("review_fix=true）")
            && !last.body.contains("pr_threads=["),
        "{}",
        last.body
    );
    let n1 = messages(&t.hub).len();
    // 変わらなければ知らせない（304）
    not_modified(&t.rec);
    t.hub.tick(1_061_000);
    assert_eq!(messages(&t.hub).len(), n1);
    // 同じ人が後で承認した
    let ok = r#"[{"id":7,"user":{"login":"reviewer"},"state":"CHANGES_REQUESTED","body":"名前を変えてください","submitted_at":"2026-11-27T00:00:00Z"},
                 {"id":8,"user":{"login":"reviewer"},"state":"APPROVED","body":"","submitted_at":"2026-11-28T00:00:00Z"}]"#;
    full_read_with(&t.rec, PR, ok, NO_THREADS);
    t.hub.tick(1_122_000);
    let last = messages(&t.hub).pop().unwrap();
    assert_eq!(messages(&t.hub).len(), n1 + 1);
    assert!(
        last.body.contains("判定: reviewer 承認")
            && last.body.contains("承認されました")
            && !last.body.contains("直す指摘"),
        "{}",
        last.body
    );
}

#[test]
fn polling_tells_body_only_comment_review_after_approval_and_marks_it_seen() {
    let mut t = setup(
        on(|g| {
            g.polling = true;
            g.auto_review_fix = true;
        }),
        FeatureState::InReview,
        false,
    );
    // 例は架空のもの: 承認だけ。続いて同じ人が本文だけのコメントのレビュー（行のスレッドは無い）を送る
    let ok = r#"[{"id":7,"user":{"login":"reviewer"},"state":"APPROVED","body":"","submitted_at":"2026-11-27T00:00:00Z"}]"#;
    full_read_with(&t.rec, PR, ok, NO_THREADS);
    t.hub.tick(1_000_000);
    let n1 = messages(&t.hub).len();
    let more = r#"[{"id":7,"user":{"login":"reviewer"},"state":"APPROVED","body":"","submitted_at":"2026-11-27T00:00:00Z"},
                   {"id":8,"user":{"login":"reviewer"},"state":"COMMENTED","body":"README の手順も直してください","submitted_at":"2026-11-28T00:00:00Z"},
                   {"id":9,"user":{"login":"other"},"state":"PENDING","body":"書きかけ","submitted_at":null}]"#;
    full_read_with(&t.rec, PR, more, NO_THREADS);
    t.hub.tick(1_061_000);
    assert_eq!(messages(&t.hub).len(), n1 + 1);
    let last = messages(&t.hub).pop().unwrap();
    assert!(
        last.notify_main > 0
            // 人ごとの最新の判定は承認のまま。本文だけのコメントは新しいレビューとして目安付きで出る
            && last.body.contains("判定: reviewer 承認・")
            && last.body.contains(
                "新しいレビュー: reviewer コメント「README の手順も直してください」（直す指摘らしい）"
            )
            && last.body.contains("本文だけのレビューに直す指摘らしいもの")
            && !last.body.contains("承認されました")
            && !last.body.contains("書きかけ"),
        "{}",
        last.body
    );
    // 知らせた位置が進む（書きかけは数えない）
    assert_eq!(t.hub.board.pr_read(t.fid).unwrap().unwrap().reviews_seen, 8);
    assert_no_token(&t.hub);
}

#[test]
fn refresh_tells_body_only_comment_review() {
    // 例は架空のもの: 本文だけのコメントのレビュー（質問）
    let mut t = setup(on(|_| {}), FeatureState::InReview, false);
    let reviews = r#"[{"id":7,"user":{"login":"reviewer"},"state":"COMMENTED","body":"この順番は意図したものですか？","submitted_at":"2026-11-27T00:00:00Z"}]"#;
    full_read_with(&t.rec, PR, reviews, NO_THREADS);
    t.hub
        .board
        .set_meta(&format!("{GH_REFRESH}{}", t.fid), "1")
        .unwrap();
    t.hub.tick(1_000_000);
    let last = messages(&t.hub).pop().unwrap();
    assert!(
        last.body.contains("判定: reviewer コメント・")
            && last.body.contains(
                "新しいレビュー: reviewer コメント「この順番は意図したものですか？」（質問らしい（返事が要りそう））"
            ),
        "{}",
        last.body
    );
}

#[test]
fn polling_only_for_in_review_features() {
    let mut t = setup(on(|g| g.polling = true), FeatureState::Open, false);
    t.hub.tick(1_000_000);
    assert!(t.rec.sent().is_empty());
}

#[test]
fn login_failure_is_told_once_and_polling_waits() {
    let mut t = setup(on(|g| g.polling = true), FeatureState::InReview, true);
    t.hub.tick(1_000_000);
    t.hub.tick(1_100_000);
    let fails: Vec<_> = messages(&t.hub)
        .into_iter()
        .filter(|m| m.body.contains("トークンを取れません"))
        .collect();
    assert_eq!(fails.len(), 1, "{fails:?}");
    assert!(fails[0].body.contains("gh auth login"));
    // 再ログインが要る印の間は取りに行かない
    assert!(t.rec.sent().is_empty());
}

#[test]
fn unauthorized_twice_marks_login_needed() {
    let mut t = setup(on(|_| {}), FeatureState::InReview, false);
    t.rec.reply(
        Method::Get,
        &format!("{BASE}/pulls/19"),
        Response::json(401, "{}", &[]),
    );
    t.rec.reply(
        Method::Get,
        &format!("{BASE}/pulls/19"),
        Response::json(401, "{}", &[]),
    );
    t.hub
        .board
        .set_meta(&format!("{GH_REFRESH}{}", t.fid), "1")
        .unwrap();
    t.hub.tick(1_000_000);
    assert!(matches!(
        t.hub.tokens.state("default"),
        SourceState::NeedsLogin { .. }
    ));
    assert!(
        t.hub
            .board
            .pr_read(t.fid)
            .unwrap()
            .unwrap()
            .error
            .unwrap()
            .contains("認証")
    );
    // 人間が「トークンを再取得」を押すと印が消える
    t.hub
        .shared
        .lock()
        .unwrap()
        .cmds
        .push(HubCmd::Retry("default".into()));
    t.hub.tick(1_001_000);
    assert!(!matches!(
        t.hub.tokens.state("default"),
        SourceState::NeedsLogin { .. }
    ));
    assert_no_token(&t.hub);
}

#[test]
fn changed_source_definitions_are_fetched_again() {
    let mut t = setup(on(|_| {}), FeatureState::InReview, false);
    t.hub
        .tokens
        .mark_needs_login("default", "テストの印", 1_000_000);
    t.hub
        .tokens
        .mark_needs_login("other", "テストの印", 1_000_000);
    // default を書いただけで中身が同じ（gh・github.com）なら印は残す
    let mut same = GithubAccount::default();
    same.token_sources.insert(
        "default".into(),
        ccc2_github::SourceDef::Gh {
            host: "github.com".into(),
        },
    );
    t.hub.set_sources(same.clone());
    assert!(matches!(
        t.hub.tokens.state("default"),
        SourceState::NeedsLogin { .. }
    ));
    // 定義を変えると、その名前の印を捨てる（ほかの名前は触らない）
    let mut changed = same;
    changed.token_sources.insert(
        "default".into(),
        ccc2_github::SourceDef::Env {
            var: None,
            host: "github.com".into(),
        },
    );
    t.hub.set_sources(changed);
    assert!(!matches!(
        t.hub.tokens.state("default"),
        SourceState::NeedsLogin { .. }
    ));
    assert!(matches!(
        t.hub.tokens.state("other"),
        SourceState::NeedsLogin { .. }
    ));
}

/// PR を 1 度読み、スレッドへの返信の下書きを置く。
fn reply_draft(t: &mut T) -> i64 {
    full_read(&t.rec, PR);
    t.hub
        .board
        .set_meta(&format!("{GH_REFRESH}{}", t.fid), "1")
        .unwrap();
    t.hub.tick(999_000);
    let tid = t.hub.board.pr_threads(t.fid).unwrap()[0].id;
    let epic = t
        .hub
        .board
        .create_epic(&NewEpic::new("直す", "PR の指摘"))
        .unwrap();
    assert_eq!(epic.id, 1);
    t.hub
        .board
        .add_pr_draft(&NewPrDraft {
            feature_id: t.fid,
            epic_id: Some(1),
            kind: Some(DraftKind::Reply),
            thread_id: Some(tid),
            body: "直しました（def456）".into(),
            resolve: true,
            author: "epic-1".into(),
            ..Default::default()
        })
        .unwrap()
        .id
}

#[test]
fn drafts_are_not_sent_without_approval() {
    let mut t = setup(
        on(|g| {
            g.replies = true;
            g.push = true;
        }),
        FeatureState::InReview,
        false,
    );
    let d = reply_draft(&mut t);
    // エージェントが道具で置けない頼みを、仮に誰かが置いても、承認していない下書きは送らない
    t.hub
        .board
        .set_meta(
            &format!("{GH_SEND}{}", t.fid),
            &serde_json::to_string(&SendRequest {
                push: true,
                drafts: vec![d],
                at: 0,
            })
            .unwrap(),
        )
        .unwrap();
    t.rec.reply(
        Method::Get,
        &format!("{BASE}/pulls/19"),
        Response::json(304, "", &[]),
    );
    t.hub.tick(1_001_000);
    assert_eq!(t.rec.writes(), 0);
    assert!(t.push.pushes.lock().unwrap().is_empty());
    assert_eq!(
        t.hub.board.get_pr_draft(d).unwrap().state,
        DraftState::Draft
    );
}

#[test]
fn approved_drafts_are_pushed_then_replied_and_resolved() {
    let mut t = setup(
        on(|g| {
            g.replies = true;
            g.push = true;
        }),
        FeatureState::InReview,
        false,
    );
    let d = reply_draft(&mut t);
    *t.push.head.lock().unwrap() = Some("def456".into());
    t.hub.board.approve_pr_drafts(t.fid, &[d], true).unwrap();
    t.rec.reply(
        Method::Get,
        &format!("{BASE}/pulls/19"),
        Response::json(304, "", &[]),
    );
    t.rec.reply(
        Method::Post,
        &format!("{BASE}/pulls/19/comments/1001/replies"),
        Response::json(
            201,
            r#"{"id":7,"html_url":"https://github.com/example-org/example-repo/pull/19#r7"}"#,
            &[],
        ),
    );
    t.rec.reply(
        Method::Post,
        "https://api.github.com/graphql",
        Response::json(
            200,
            r#"{"data":{"resolveReviewThread":{"thread":{"isResolved":true}}}}"#,
            &[],
        ),
    );
    full_read(&t.rec, &PR.replace("abc123", "def456"));
    t.hub.tick(1_002_000);
    let pushes = t.push.pushes.lock().unwrap().clone();
    assert_eq!(pushes.len(), 1);
    assert_eq!(pushes[0].lease.as_deref(), Some("abc123"));
    assert_eq!(
        (pushes[0].local.as_str(), pushes[0].remote.as_str()),
        ("feat/a", "feat/a")
    );
    let dr = t.hub.board.get_pr_draft(d).unwrap();
    assert_eq!(dr.state, DraftState::Sent, "{:?}", dr.result);
    assert!(dr.result.unwrap().contains("解決済み"));
    // PR の時点が新しい先頭になる
    assert_eq!(
        t.hub.board.get_feature(t.fid).unwrap().pr_rev.as_deref(),
        Some("def456")
    );
    let msgs = messages(&t.hub);
    assert!(
        msgs.iter()
            .any(|m| m.epic_id == Some(1) && m.body.contains("送りました"))
    );
    assert_no_token(&t.hub);
}

#[test]
fn send_without_push_refuses_when_local_head_differs() {
    let mut t = setup(on(|g| g.replies = true), FeatureState::InReview, false);
    let d = reply_draft(&mut t);
    *t.push.head.lock().unwrap() = Some("zzz".into());
    t.hub.board.approve_pr_drafts(t.fid, &[d], false).unwrap();
    t.rec.reply(
        Method::Get,
        &format!("{BASE}/pulls/19"),
        Response::json(304, "", &[]),
    );
    t.hub.tick(1_002_000);
    assert_eq!(t.rec.writes(), 0);
    let dr = t.hub.board.get_pr_draft(d).unwrap();
    assert_eq!(dr.state, DraftState::Failed);
    assert!(dr.result.unwrap().contains("push してから"));
}

fn git(dir: &std::path::Path, args: &[&str]) {
    let o = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
}

#[test]
fn approved_create_pushes_creates_and_freezes_the_branch() {
    let repo_dir = tempfile::tempdir().unwrap();
    let rd = repo_dir.path();
    git(rd, &["init", "-q", "-b", "main"]);
    git(
        rd,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "commit",
            "--allow-empty",
            "-q",
            "-m",
            "a",
        ],
    );
    git(rd, &["branch", "feat/b"]);
    let rd_s = rd.canonicalize().unwrap().display().to_string();
    let mut t = setup(on(|g| g.create_pr = true), FeatureState::InReview, false);
    let b = &t.hub.board;
    let p = b
        .create_project(&NewProject {
            name: "q".into(),
            dir: rd_s.clone(),
            ..Default::default()
        })
        .unwrap();
    b.set_project_github(p.id, &on(|g| g.create_pr = true))
        .unwrap();
    let trunk = b
        .add_feature(&NewFeature {
            project_id: Some(p.id),
            repo: rd_s.clone(),
            name: "main".into(),
            kind: Some(FeatureKind::Trunk),
            ..Default::default()
        })
        .unwrap();
    let f = b
        .add_feature(&NewFeature {
            project_id: Some(p.id),
            repo: rd_s,
            name: "feat/b".into(),
            parent_id: Some(trunk.id),
            ..Default::default()
        })
        .unwrap();
    let d = b
        .add_pr_draft(&NewPrDraft {
            feature_id: f.id,
            kind: Some(DraftKind::Create),
            title: "B".into(),
            body: "説明".into(),
            base: Some("main".into()),
            author: "main".into(),
            ..Default::default()
        })
        .unwrap();
    // 承認の前は何もしない
    t.hub.tick(1_000_000);
    assert!(t.push.pushes.lock().unwrap().is_empty());
    *t.push.head.lock().unwrap() = Some("x".into());
    t.hub.board.approve_pr_drafts(f.id, &[d.id], false).unwrap();
    assert!(
        t.hub
            .board
            .get_meta(&format!("{GH_CREATE}{}", d.id))
            .unwrap()
            .is_some()
    );
    t.rec.reply(Method::Post, &format!("{BASE}/pulls"), Response::json(201, r#"{"id":1,"number":21,"html_url":"https://github.com/example-org/example-repo/pull/21"}"#, &[]));
    t.hub.tick(1_001_000);
    let dr = t.hub.board.get_pr_draft(d.id).unwrap();
    assert_eq!(dr.state, DraftState::Sent, "{:?}", dr.result);
    let f2 = t.hub.board.get_feature(f.id).unwrap();
    assert_eq!(f2.pr_number, Some(21));
    assert_eq!(f2.state, FeatureState::InReview);
    let body = t.rec.sent().last().unwrap().body.clone().unwrap();
    assert!(
        body.contains(r#""base":"main""#) && body.contains(r#""head":"feat/b""#),
        "{body}"
    );
    assert_eq!(t.push.pushes.lock().unwrap()[0].remote, "feat/b");
    assert_no_token(&t.hub);
}

#[test]
fn pr_url_of_another_repository_is_refused() {
    let t = setup(on(|_| {}), FeatureState::InReview, false);
    let repo = Repo::parse_slug("github.com", "example-org/example-repo").unwrap();
    let mut f = t.hub.board.get_feature(t.fid).unwrap();
    assert_eq!(Hub::pr_number(&f, &repo), Ok(19));
    f.pr_url = Some("https://github.com/other-org/other/pull/3".into());
    assert!(Hub::pr_number(&f, &repo).unwrap_err().contains("違う"));
}

#[test]
fn polling_tells_force_push_conflict_and_dismissed_approval() {
    let mut t = setup(on(|g| g.polling = true), FeatureState::InReview, false);
    // 例は架空のもの: 承認された PR に、人間が手で force push した。衝突も出た
    let approved = r#"[{"id":7,"user":{"login":"reviewer"},"state":"APPROVED","body":"LGTM","submitted_at":"2026-11-27T00:00:00Z"}]"#;
    let clean = PR.replace(
        r#""user""#,
        r#""mergeable":true,"mergeable_state":"clean","user""#,
    );
    full_read_with(&t.rec, &clean, approved, NO_THREADS);
    t.hub.tick(1_000_000);
    let n1 = messages(&t.hub).len();
    let r = t.hub.board.pr_read(t.fid).unwrap().unwrap();
    assert_eq!(
        (r.conflict, r.mergeable_state.as_str()),
        (Some(false), "clean")
    );
    assert_eq!(r.prev_head_sha, None);
    // 先頭が変わり、衝突が出て、承認が取り下げられた
    let dismissed = approved.replace("APPROVED", "DISMISSED");
    let dirty = PR.replace("abc123", "def456").replace(
        r#""user""#,
        r#""mergeable":false,"mergeable_state":"dirty","user""#,
    );
    full_read_with(&t.rec, &dirty, &dismissed, NO_THREADS);
    t.rec.reply(
        Method::Get,
        &format!("{BASE}/compare/abc123...def456?per_page=1"),
        Response::json(200, r#"{"status":"diverged"}"#, &[]),
    );
    t.hub.tick(1_061_000);
    let msgs = messages(&t.hub);
    assert_eq!(msgs.len(), n1 + 1);
    let last = msgs.last().unwrap();
    assert!(
        last.notify_main > 0
            && last
                .body
                .contains("先頭のコミットが abc123 → def456 に変わりました（force push）")
            && last.body.contains("base（main）と衝突しています")
            && last.body.contains("reviewer の承認が取り下げられました")
            && last.body.contains("再承認が要ります"),
        "{}",
        last.body
    );
    let r = t.hub.board.pr_read(t.fid).unwrap().unwrap();
    assert_eq!(
        (r.conflict, r.force_pushed, r.prev_head_sha.as_deref()),
        (Some(true), Some(true), Some("abc123"))
    );
    // feature_list の「PR の時点」も GitHub 上の先頭になる
    assert_eq!(
        t.hub.board.get_feature(t.fid).unwrap().pr_rev.as_deref(),
        Some("def456")
    );
    // GitHub が計算中（mergeable が null）なら知らせず、前の値を残す
    let computing = PR.replace("abc123", "def456").replace(
        r#""user""#,
        r#""mergeable":null,"mergeable_state":"unknown","user""#,
    );
    full_read_with(&t.rec, &computing, &dismissed, NO_THREADS);
    t.hub.tick(1_122_000);
    assert_eq!(messages(&t.hub).len(), n1 + 1);
    let r = t.hub.board.pr_read(t.fid).unwrap().unwrap();
    assert_eq!(r.conflict, Some(true));
    assert_eq!(r.prev_head_sha.as_deref(), Some("abc123"));
    // 衝突が消えた（先頭は同じ・普通の push ではない）
    let solved = PR.replace("abc123", "def456").replace(
        r#""user""#,
        r#""mergeable":true,"mergeable_state":"blocked","user""#,
    );
    full_read_with(&t.rec, &solved, &dismissed, NO_THREADS);
    t.hub.tick(1_183_000);
    let msgs = messages(&t.hub);
    assert_eq!(msgs.len(), n1 + 2);
    let last = msgs.last().unwrap();
    assert!(
        last.body.contains("が変わりました。衝突が消えました。")
            && !last.body.contains("先頭のコミット"),
        "{}",
        last.body
    );
    // 普通の push（前の先頭が祖先）
    let pushed = PR.replace("abc123", "fed789").replace(
        r#""user""#,
        r#""mergeable":true,"mergeable_state":"blocked","user""#,
    );
    full_read_with(&t.rec, &pushed, &dismissed, NO_THREADS);
    t.rec.reply(
        Method::Get,
        &format!("{BASE}/compare/def456...fed789?per_page=1"),
        Response::json(200, r#"{"status":"ahead"}"#, &[]),
    );
    t.hub.tick(1_244_000);
    let last = messages(&t.hub).pop().unwrap();
    assert!(
        last.body.contains("def456 → fed789 に変わりました（push）")
            && last.body.contains("pr_status で GitHub 上の先頭")
            && !last.body.contains("衝突"),
        "{}",
        last.body
    );
    assert_no_token(&t.hub);
    assert_eq!(t.rec.writes(), 0);
}

#[test]
fn refresh_tells_github_head_and_conflict() {
    let mut t = setup(on(|_| {}), FeatureState::InReview, false);
    let pr = PR.replace(
        r#""user""#,
        r#""mergeable":true,"mergeable_state":"clean","user""#,
    );
    full_read(&t.rec, &pr);
    t.hub
        .board
        .set_meta(&format!("{GH_REFRESH}{}", t.fid), "1")
        .unwrap();
    t.hub.tick(1_000_000);
    let last = messages(&t.hub).pop().unwrap();
    assert!(
        last.body.contains("GitHub 上の先頭 abc123（") && last.body.contains("・衝突なし。"),
        "{}",
        last.body
    );
}

/// マージの片付けの試験の舞台: 手元のリポジトリ（main・feat/a・その上の feat/c）と、
/// feat/a を main へ squash でマージした偽物の GitHub（手元を複製したリポジトリ）。
struct MergeStage {
    t: T,
    local: tempfile::TempDir,
    _remote: tempfile::TempDir,
    pid: i64,
    fid: i64,
    child: i64,
    remote_main: String,
}

fn gitc(dir: &std::path::Path, args: &[&str]) -> String {
    let o = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

fn merge_stage() -> MergeStage {
    let local = tempfile::tempdir().unwrap();
    let ld = local.path();
    gitc(ld, &["init", "-q", "-b", "main"]);
    std::fs::write(ld.join("a.txt"), "1\n").unwrap();
    gitc(ld, &["add", "."]);
    gitc(ld, &["commit", "-q", "-m", "base"]);
    let fork = gitc(ld, &["rev-parse", "HEAD"]);
    gitc(ld, &["checkout", "-q", "-b", "feat/a"]);
    std::fs::write(ld.join("b.txt"), "b\n").unwrap();
    gitc(ld, &["add", "."]);
    gitc(ld, &["commit", "-q", "-m", "a"]);
    let a_head = gitc(ld, &["rev-parse", "HEAD"]);
    gitc(ld, &["checkout", "-q", "-b", "feat/c"]);
    std::fs::write(ld.join("c.txt"), "c\n").unwrap();
    gitc(ld, &["add", "."]);
    gitc(ld, &["commit", "-q", "-m", "c"]);
    gitc(ld, &["checkout", "-q", "main"]);
    // 偽物の GitHub: feat/a を main へ squash でマージした
    let remote = tempfile::tempdir().unwrap();
    let rd = remote.path().join("r");
    gitc(
        remote.path(),
        &["clone", "-q", &ld.display().to_string(), "r"],
    );
    gitc(&rd, &["merge", "-q", "--squash", "origin/feat/a"]);
    gitc(&rd, &["commit", "-q", "-m", "A (#19)"]);
    let remote_main = gitc(&rd, &["rev-parse", "HEAD"]);
    let ls = ld.canonicalize().unwrap().display().to_string();
    let t = setup(on(|_| {}), FeatureState::InReview, false);
    *t.push.remote.lock().unwrap() = Some(rd);
    let b = &t.hub.board;
    let p = b
        .create_project(&NewProject {
            name: "q".into(),
            dir: ls.clone(),
            ..Default::default()
        })
        .unwrap();
    b.set_project_github(p.id, &on(|_| {})).unwrap();
    let trunk = b
        .add_feature(&NewFeature {
            project_id: Some(p.id),
            repo: ls.clone(),
            name: "main".into(),
            kind: Some(FeatureKind::Trunk),
            ..Default::default()
        })
        .unwrap();
    let f = b
        .add_feature(&NewFeature {
            project_id: Some(p.id),
            repo: ls.clone(),
            name: "feat/a".into(),
            parent_id: Some(trunk.id),
            ..Default::default()
        })
        .unwrap();
    b.set_feature_fork(f.id, Some(trunk.id), &fork).unwrap();
    let c = b
        .add_feature(&NewFeature {
            project_id: Some(p.id),
            repo: ls,
            name: "feat/c".into(),
            parent_id: Some(f.id),
            ..Default::default()
        })
        .unwrap();
    b.set_feature_fork(c.id, Some(f.id), &a_head).unwrap();
    b.set_feature_pr(
        f.id,
        Some("https://github.com/example-org/example-repo/pull/19"),
        Some(19),
    )
    .unwrap();
    b.set_feature_state(f.id, FeatureState::InReview, Some(&a_head))
        .unwrap();
    let pr = format!(
        r#"{{"number":19,"state":"closed","merged":true,"title":"A","html_url":"https://github.com/example-org/example-repo/pull/19","head":{{"ref":"feat/a","sha":"{a_head}"}},"base":{{"ref":"main","sha":"{remote_main}"}},"user":{{"login":"alice"}}}}"#
    );
    full_read_with(&t.rec, &pr, "[]", NO_THREADS);
    t.hub
        .board
        .set_meta(&format!("{GH_REFRESH}{}", f.id), "1")
        .unwrap();
    MergeStage {
        pid: p.id,
        fid: f.id,
        child: c.id,
        remote_main,
        local,
        _remote: remote,
        t,
    }
}

#[test]
fn merged_pr_is_settled_without_pull_and_local_trunk_is_fast_forwarded() {
    let mut m = merge_stage();
    let _ = m.pid;
    m.t.hub.tick(1_000_000);
    let b = &m.t.hub.board;
    let f = b.get_feature(m.fid).unwrap();
    assert_eq!(f.state, FeatureState::Merged);
    // 手元の main（開いていて変更なし）は GitHub の先頭まで進んだ
    assert_eq!(gitc(m.local.path(), &["rev-parse", "main"]), m.remote_main);
    let last = messages(&m.t.hub)
        .into_iter()
        .rfind(|x| x.body.contains("片付けました"))
        .unwrap();
    assert!(
        last.notify_main > 0
            && last
                .body
                .contains("手元の main も GitHub の先頭まで進めました"),
        "{}",
        last.body
    );
    // 子は main へ付け替え、載せ替えを頼んだ（手元の main の上に載せるので、載せ替えの先は付けない）
    let c = b.get_feature(m.child).unwrap();
    assert_eq!(c.parent_id, f.parent_id);
    assert!(
        b.get_meta(&format!(
            "{}{}",
            ccc2_mcp::features::RESTACK_REQUEST,
            m.child
        ))
        .unwrap()
        .is_some()
    );
    assert!(
        b.get_meta(&format!("{}{}", ccc2_mcp::features::RESTACK_ONTO, m.child))
            .unwrap()
            .is_none()
    );
    assert!(!ccc2_mcp::github::merge_pending(b, &f));
    assert_eq!(m.t.rec.writes(), 0);
    assert_no_token(&m.t.hub);
}

#[test]
fn merged_pr_is_settled_on_the_fetched_trunk_when_local_trunk_is_dirty() {
    let mut m = merge_stage();
    let before = gitc(m.local.path(), &["rev-parse", "main"]);
    std::fs::write(m.local.path().join("a.txt"), "書きかけ\n").unwrap();
    m.t.hub.tick(1_000_000);
    let b = &m.t.hub.board;
    assert_eq!(b.get_feature(m.fid).unwrap().state, FeatureState::Merged);
    // 手元の main には触れない
    assert_eq!(gitc(m.local.path(), &["rev-parse", "main"]), before);
    let last = messages(&m.t.hub)
        .into_iter()
        .rfind(|x| x.body.contains("片付けました"))
        .unwrap();
    assert!(
        last.body.contains("手元の main は進めていません")
            && last.body.contains("コミットしていない変更")
            && last
                .body
                .contains("GitHub から取ってきた main で行いました"),
        "{}",
        last.body
    );
    // 子は取ってきた main の先頭の上に載せ替わる
    let onto_key = format!("{}{}", ccc2_mcp::features::RESTACK_ONTO, m.child);
    assert_eq!(
        b.get_meta(&onto_key).unwrap().as_deref(),
        Some(m.remote_main.as_str())
    );
    let c = b.get_feature(m.child).unwrap();
    let r = ccc2_mcp::features::restack(b, &c).unwrap();
    assert!(
        r.texts
            .iter()
            .any(|t| t.contains("GitHub から取ってきた main の先頭")),
        "{:?}",
        r.texts
    );
    let new_c = gitc(m.local.path(), &["rev-parse", "feat/c"]);
    assert_eq!(
        gitc(m.local.path(), &["rev-parse", &format!("{new_c}~1")]),
        m.remote_main
    );
    assert!(b.get_meta(&onto_key).unwrap().is_none());
}

#[test]
fn merged_pr_that_cannot_be_settled_is_left_to_main_and_shown_as_pending() {
    let mut m = merge_stage();
    // 後継が決まらない: 子が 2 つあり、feat/a に動いている Epic が残っている
    let b = &m.t.hub.board;
    let f = b.get_feature(m.fid).unwrap();
    b.add_feature(&NewFeature {
        project_id: Some(m.pid),
        repo: f.repo.clone(),
        name: "feat/d".into(),
        parent_id: Some(f.id),
        ..Default::default()
    })
    .unwrap();
    b.create_epic(&NewEpic {
        project_id: Some(m.pid),
        base_branch: Some("feat/a".into()),
        review_fix: true,
        ..NewEpic::new("残り", "feat/a の指摘を直す")
    })
    .unwrap();
    m.t.hub.tick(1_000_000);
    let b = &m.t.hub.board;
    let f = b.get_feature(m.fid).unwrap();
    assert_eq!(f.state, FeatureState::InReview);
    assert!(ccc2_mcp::github::merge_pending(b, &f));
    assert_eq!(
        ccc2_mcp::github::state_label(b, &f),
        "マージ済み（確定待ち）"
    );
    let last = messages(&m.t.hub)
        .into_iter()
        .rfind(|x| x.body.contains("自動では確定できませんでした"))
        .unwrap();
    assert!(
        last.notify_main > 0 && last.body.contains("successor"),
        "{}",
        last.body
    );
}

// ---- SAML の取り消しの 403 が続いたら、ghtkn でログインし直す（revoke → auth） ----

/// 偽物の ghtkn（`ghtkn get -f json` に JSON を返す）。
struct FakeGhtknGet;
impl Exec for FakeGhtknGet {
    fn run(
        &self,
        argv: &[String],
        _e: &[(String, String)],
        _s: Option<&str>,
        _t: Duration,
    ) -> std::io::Result<Output> {
        assert_eq!(argv[..2], ["ghtkn".to_string(), "get".to_string()]);
        // ghtkn の取り方は get だけを流す（revoke・auth は Relogin の口だけが流す）
        assert!(!argv.iter().any(|a| a == "revoke" || a == "auth"));
        Ok(Output {
            code: Some(0),
            stdout: format!(
                r#"{{"access_token":"{TOKEN}","expiration_date":"2099-01-01T00:00:00Z"}}"#
            ),
            stderr: String::new(),
        })
    }
}

/// 頼まれたログインし直し（取り方・App・SSO の URL）。
type ReloginCall = (String, Option<String>, Option<String>);

/// 偽物のログインし直し: 頼まれた中身を覚え、すぐ「通った」にする。
#[derive(Default)]
struct FakeRelogin {
    calls: Mutex<Vec<ReloginCall>>,
}
impl Relogin for FakeRelogin {
    fn start(&self, source: &str, app: Option<&str>, sso: Option<&str>, shared: HubRef) -> bool {
        self.calls.lock().unwrap().push((
            source.into(),
            app.map(str::to_string),
            sso.map(str::to_string),
        ));
        shared
            .lock()
            .unwrap()
            .cmds
            .push(HubCmd::Relogged(source.into()));
        true
    }
}

const SAML_403: &str = r#"{"message":"Resource protected by organization SAML enforcement. Your token's access was revoked by the organization."}"#;
const SSO: &str = "https://github.com/orgs/example-org/sso?authorization_request=EXAMPLE";

fn saml_403(rec: &Recorded) {
    for _ in 0..2 {
        rec.reply(
            Method::Get,
            &format!("{BASE}/pulls/19"),
            Response::json(
                403,
                SAML_403,
                &[("X-GitHub-SSO", &format!("required; url={SSO}"))],
            ),
        );
    }
}

fn ghtkn_setup(relogin: Arc<FakeRelogin>) -> T {
    let mut t = setup(
        on(|g| g.token_source = "work".into()),
        FeatureState::InReview,
        false,
    );
    t.hub.env.exec = Arc::new(FakeGhtknGet);
    t.hub.env.relogin = relogin;
    let mut a = GithubAccount::default();
    a.token_sources.insert(
        "work".into(),
        SourceDef::Ghtkn {
            app: Some("example-app".into()),
            manage_agent: false,
            min_expiration: "30m".into(),
            stop_on_exit: false,
            host: "github.com".into(),
        },
    );
    t.hub.set_sources(a);
    t
}

#[test]
fn saml_403_after_retry_starts_relogin_and_rereads() {
    let relogin = Arc::new(FakeRelogin::default());
    let mut t = ghtkn_setup(relogin.clone());
    saml_403(&t.rec);
    t.hub
        .board
        .set_meta(&format!("{GH_REFRESH}{}", t.fid), "1")
        .unwrap();
    t.hub.tick(1_000_000);
    // 取り直して 1 回送り直し、それでも 403 → 取り消された印 → revoke → auth を 1 回始める
    assert_eq!(t.rec.sent().len(), 2);
    assert!(matches!(
        t.hub.tokens.state("work"),
        SourceState::Revoked { sso_url: Some(ref u), .. } if u == SSO
    ));
    assert_eq!(
        *relogin.calls.lock().unwrap(),
        vec![(
            "work".to_string(),
            Some("example-app".to_string()),
            Some(SSO.to_string())
        )]
    );
    // 知らせ: 人間に頼むことが新しい流れ（revoke → auth・コード・SSO の URL・ほかの道具への響き）
    let told: Vec<String> = messages(&t.hub).into_iter().map(|m| m.body).collect();
    let hint = told
        .iter()
        .find(|b| b.contains("人間に頼むこと"))
        .expect("知らせがある");
    assert!(
        hint.contains("ghtkn revoke example-app → ghtkn auth example-app")
            && hint.contains("device flow のコード")
            && hint.contains(SSO)
            && hint.contains("ログインし直す（revoke → auth）")
            && hint.contains("コンソールの gh"),
        "{hint}"
    );
    assert!(!hint.contains("ghtkn auth して"), "{hint}");
    // ログインし直しが通った（Relogged）→ 次の tick で印を消し、PR を読み直す
    full_read(&t.rec, PR);
    t.hub.tick(1_001_000);
    assert!(
        t.hub.tokens.state("work").is_ok(),
        "{:?}",
        t.hub.tokens.state("work")
    );
    let last = messages(&t.hub).pop().unwrap();
    assert!(last.body.contains("読み直しました"), "{}", last.body);
    assert_eq!(t.rec.sent().len(), 7);
    assert_no_token(&t.hub);
}

#[test]
fn relogin_is_not_repeated_automatically_within_thirty_minutes() {
    struct Slow(Mutex<u32>);
    impl Relogin for Slow {
        fn start(&self, _: &str, _: Option<&str>, _: Option<&str>, _: HubRef) -> bool {
            *self.0.lock().unwrap() += 1;
            true
        }
    }
    let slow = Arc::new(Slow(Mutex::new(0)));
    let mut t = ghtkn_setup(Arc::new(FakeRelogin::default()));
    t.hub.env.relogin = slow.clone();
    for (i, now) in [1_000_000i64, 1_100_000].into_iter().enumerate() {
        saml_403(&t.rec);
        // 人間が「トークンを再取得」を押して、また 403 になった
        if i > 0 {
            t.hub
                .shared
                .lock()
                .unwrap()
                .cmds
                .push(HubCmd::Retry("work".into()));
        }
        t.hub
            .board
            .set_meta(&format!("{GH_REFRESH}{}", t.fid), "1")
            .unwrap();
        t.hub.tick(now);
    }
    assert_eq!(*slow.0.lock().unwrap(), 1);
    // 人間がボタンを押せば、間を置かずに始める
    t.hub
        .shared
        .lock()
        .unwrap()
        .cmds
        .push(HubCmd::Relogin("work".into()));
    t.hub.tick(1_101_000);
    assert_eq!(*slow.0.lock().unwrap(), 2);
    // 最後に始めてから 30 分たてば、自動でもまた始める
    t.hub
        .shared
        .lock()
        .unwrap()
        .cmds
        .push(HubCmd::Retry("work".into()));
    saml_403(&t.rec);
    t.hub
        .board
        .set_meta(&format!("{GH_REFRESH}{}", t.fid), "1")
        .unwrap();
    t.hub.tick(1_101_000 + 31 * 60 * 1000);
    assert_eq!(*slow.0.lock().unwrap(), 3);
}

#[test]
fn saml_403_on_non_ghtkn_source_only_tells_human() {
    // gh の取り方では revoke → auth を流さない（NoRelogin は呼ばれると panic）
    let mut t = setup(on(|_| {}), FeatureState::InReview, false);
    saml_403(&t.rec);
    t.hub
        .board
        .set_meta(&format!("{GH_REFRESH}{}", t.fid), "1")
        .unwrap();
    t.hub.tick(1_000_000);
    assert!(matches!(
        t.hub.tokens.state("default"),
        SourceState::Revoked { .. }
    ));
    let told: Vec<String> = messages(&t.hub).into_iter().map(|m| m.body).collect();
    let hint = told.iter().find(|b| b.contains("人間に頼むこと")).unwrap();
    assert!(
        hint.contains(SSO) && hint.contains("トークンを再取得"),
        "{hint}"
    );
    assert!(!hint.contains("revoke"), "{hint}");
    assert_no_token(&t.hub);
}

// ---- 会話欄の普通のコメント（issue comments） ----

/// 1 回の読みの応答（会話欄のコメントを選ぶ。レビュー・スレッドは無し）。
fn read_with_comments(rec: &Recorded, comments: &str, etag: &str) {
    rec.reply(
        Method::Get,
        &format!("{BASE}/pulls/19"),
        Response::json(200, PR, &[("ETag", "\"p\"")]),
    );
    rec.reply(
        Method::Get,
        &format!("{BASE}/pulls/19/reviews?per_page=100"),
        Response::json(200, "[]", &[("ETag", "\"r\"")]),
    );
    rec.reply(
        Method::Get,
        &format!("{BASE}/pulls/19/comments?per_page=100"),
        Response::json(200, "[]", &[("ETag", "\"c\"")]),
    );
    rec.reply(
        Method::Get,
        &format!("{BASE}/issues/19/comments?per_page=100"),
        Response::json(200, comments, &[("ETag", etag)]),
    );
    rec.reply(
        Method::Post,
        "https://api.github.com/graphql",
        Response::json(200, NO_THREADS, &[]),
    );
}

// 架空のコメント
const ISSUE_COMMENTS_1: &str = r#"[{"id":501,"user":{"login":"alice"},"body":"この関数名を変えてください","created_at":"2026-12-01T00:00:00Z","html_url":"https://github.com/example-org/example-repo/pull/19#issuecomment-501"}]"#;
const ISSUE_COMMENTS_2: &str = r#"[{"id":501,"user":{"login":"alice"},"body":"この関数名を変えてください","created_at":"2026-12-01T00:00:00Z"},
 {"id":502,"user":{"login":"me"},"body":"直しました（abc1234）","created_at":"2026-12-01T01:00:00Z"},
 {"id":503,"user":{"login":"bob"},"body":"ありがとう、良さそうです","created_at":"2026-12-01T02:00:00Z"}]"#;

#[test]
fn polling_tells_new_issue_comments_once_and_skips_own() {
    let mut t = setup(
        on(|g| {
            g.polling = true;
            g.auto_review_fix = true;
        }),
        FeatureState::InReview,
        false,
    );
    read_with_comments(&t.rec, ISSUE_COMMENTS_1, "\"i1\"");
    t.hub.tick(1_000_000);
    let last = messages(&t.hub).pop().unwrap();
    assert!(
        last.body.contains("会話欄の新しいコメント 1 件: alice「この関数名を変えてください」（直す指摘らしい）")
            && last.body.contains("会話欄のコメント 1 件（新しい 1 件）")
            && last.body.contains("review_fix の Epic を起こすか")
            // 言葉の目安だけでは自動で起こさない
            && !last.body.contains("自動でレビュー対応を起こす設定です"),
        "{}",
        last.body
    );
    assert_eq!(
        t.hub.board.pr_read(t.fid).unwrap().unwrap().comments_seen,
        501
    );
    // ccc2 が送ったコメント（承認して送った下書きと本文が同じ）は新しいコメントに数えない
    let d = t
        .hub
        .board
        .add_pr_draft(&ccc2_board::github::NewPrDraft {
            feature_id: t.fid,
            kind: Some(ccc2_board::github::DraftKind::Comment),
            body: "直しました（abc1234）".into(),
            author: "epic-1".into(),
            ..Default::default()
        })
        .unwrap();
    t.hub
        .board
        .set_pr_draft_state(d.id, DraftState::Sent, Some("送った"))
        .unwrap();
    let n = messages(&t.hub).len();
    read_with_comments(&t.rec, ISSUE_COMMENTS_2, "\"i2\"");
    t.hub.tick(1_061_000);
    let all = messages(&t.hub);
    assert_eq!(all.len(), n + 1);
    let last = all.last().unwrap();
    assert!(
        last.body.contains("会話欄の新しいコメント 1 件: bob「ありがとう、良さそうです」（感想・連絡など（直す指摘ではなさそう））")
            && last.body.contains("会話欄のコメント 2 件（新しい 1 件）")
            && !last.body.contains("me「"),
        "{}",
        last.body
    );
    // 変わらなければ（304）知らせない
    not_modified(&t.rec);
    t.hub.tick(1_122_000);
    assert_eq!(messages(&t.hub).len(), n + 1);
    assert_no_token(&t.hub);
}

#[test]
fn refresh_tells_issue_comment_counts() {
    let mut t = setup(on(|_| {}), FeatureState::InReview, false);
    read_with_comments(&t.rec, ISSUE_COMMENTS_1, "\"i1\"");
    t.hub
        .board
        .set_meta(&format!("{GH_REFRESH}{}", t.fid), "1")
        .unwrap();
    t.hub.tick(1_000_000);
    let last = messages(&t.hub).pop().unwrap();
    assert!(
        last.body.contains("読み直しました")
            && last.body.contains("会話欄のコメント 1 件（新しい 1 件）")
            && last.body.contains("alice「この関数名を変えてください」"),
        "{}",
        last.body
    );
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n0000IHDR";

/// 画像の写しを取って、添付にする。
fn attachment(t: &T, name: &str) -> pr_assets::Attachment {
    let p = t._dir.path().join(name);
    std::fs::write(&p, PNG).unwrap();
    t.hub.board.store_asset(&p).unwrap()
}

/// 本文の画像の位置に置く印（画像 1 枚目・before.png）。
const MARK: &str = "（画像 1「before.png」: GitHub の画面でここに貼ってください）";

/// 画像を送るときに、リポジトリ・アップロードの口へ書いていないこと。
fn assert_no_upload(rec: &Recorded) {
    assert!(
        rec.sent().iter().all(|s| !s.url.contains("/git/")
            && !s.url.contains("uploads.github.com")
            && !s.url.contains("user-attachments")
            && !s.body.as_deref().unwrap_or("").contains("refs/ccc/assets")),
        "{:?}",
        rec.sent().iter().map(|s| s.url.clone()).collect::<Vec<_>>()
    );
}

/// 画像を添付した会話欄のコメントの下書きを置き、承認する。
fn approved_comment_with_image(t: &mut T) -> i64 {
    let _ = reply_draft(t);
    let a = attachment(t, "before.png");
    *t.push.head.lock().unwrap() = Some("abc123".into());
    let d = t
        .hub
        .board
        .add_pr_draft(&NewPrDraft {
            feature_id: t.fid,
            epic_id: Some(1),
            kind: Some(DraftKind::Comment),
            body: "画面の前: ![前](attachment:before.png)".into(),
            author: "epic-1".into(),
            attachments: vec![a],
            ..Default::default()
        })
        .unwrap()
        .id;
    t.hub.board.approve_pr_drafts(t.fid, &[d], false).unwrap();
    d
}

#[test]
fn approved_comment_marks_images_for_pasting_without_uploading() {
    let mut t = setup(on(|g| g.replies = true), FeatureState::InReview, false);
    let d = approved_comment_with_image(&mut t);
    t.rec.reply(
        Method::Get,
        &format!("{BASE}/pulls/19"),
        Response::json(304, "", &[]),
    );
    t.rec.reply(
        Method::Post,
        &format!("{BASE}/issues/19/comments"),
        Response::json(
            201,
            r#"{"id":9,"html_url":"https://github.com/example-org/example-repo/pull/19#c9"}"#,
            &[],
        ),
    );
    full_read(&t.rec, PR);
    t.hub.tick(1_002_000);
    let dr = t.hub.board.get_pr_draft(d).unwrap();
    assert_eq!(dr.state, DraftState::Sent, "{:?}", dr.result);
    // 書いたのはコメントだけ（画像は上げない）
    let sent = t.rec.sent();
    let writes: Vec<&str> = sent
        .iter()
        .filter(|s| s.method == Method::Post && !s.url.ends_with("/graphql"))
        .map(|s| s.url.trim_start_matches(BASE))
        .collect();
    assert_eq!(writes, vec!["/issues/19/comments"]);
    assert_no_upload(&t.rec);
    // 本文の画像の位置は「手で貼る」印になる
    let c = sent
        .iter()
        .find(|s| s.url.ends_with("/issues/19/comments"))
        .unwrap();
    let body: serde_json::Value = serde_json::from_str(c.body.as_deref().unwrap()).unwrap();
    assert_eq!(body["body"], format!("画面の前: {MARK}"));
    // 送った本文を記録し、上げた記録は作らない。結果・知らせに貼る画像と写しの場所が出る
    assert_eq!(dr.body, format!("画面の前: {MARK}"));
    assert!(dr.assets.is_none());
    let copy = t.hub.board.asset_path(&dr.attachments[0]).unwrap();
    let result = dr.result.unwrap();
    assert!(
        result.contains("手で貼る画像 1 枚: 1. before.png"),
        "{result}"
    );
    assert!(result.contains(&copy.display().to_string()), "{result}");
    assert!(
        messages(&t.hub)
            .iter()
            .any(|m| m.body.contains("手で貼る画像 1 枚"))
    );
    assert_no_token(&t.hub);
}

#[test]
fn approved_create_with_images_marks_the_description_and_pushes() {
    let repo_dir = tempfile::tempdir().unwrap();
    let rd = repo_dir.path();
    git(rd, &["init", "-q", "-b", "main"]);
    git(
        rd,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "commit",
            "--allow-empty",
            "-q",
            "-m",
            "a",
        ],
    );
    git(rd, &["branch", "feat/b"]);
    let rd_s = rd.canonicalize().unwrap().display().to_string();
    let mut t = setup(on(|g| g.create_pr = true), FeatureState::InReview, false);
    let a = attachment(&t, "before.png");
    let b = &t.hub.board;
    let p = b
        .create_project(&NewProject {
            name: "q".into(),
            dir: rd_s.clone(),
            ..Default::default()
        })
        .unwrap();
    b.set_project_github(p.id, &on(|g| g.create_pr = true))
        .unwrap();
    let trunk = b
        .add_feature(&NewFeature {
            project_id: Some(p.id),
            repo: rd_s.clone(),
            name: "main".into(),
            kind: Some(FeatureKind::Trunk),
            ..Default::default()
        })
        .unwrap();
    let f = b
        .add_feature(&NewFeature {
            project_id: Some(p.id),
            repo: rd_s,
            name: "feat/b".into(),
            parent_id: Some(trunk.id),
            ..Default::default()
        })
        .unwrap();
    let d = b
        .add_pr_draft(&NewPrDraft {
            feature_id: f.id,
            kind: Some(DraftKind::Create),
            title: "B".into(),
            body: "説明".into(),
            base: Some("main".into()),
            author: "main".into(),
            attachments: vec![a],
            ..Default::default()
        })
        .unwrap();
    *t.push.head.lock().unwrap() = Some("x".into());
    t.hub.board.approve_pr_drafts(f.id, &[d.id], false).unwrap();
    t.rec.reply(Method::Post, &format!("{BASE}/pulls"), Response::json(201, r#"{"id":1,"number":21,"html_url":"https://github.com/example-org/example-repo/pull/21"}"#, &[]));
    t.hub.tick(1_002_000);
    let dr = t.hub.board.get_pr_draft(d.id).unwrap();
    assert_eq!(dr.state, DraftState::Sent, "{:?}", dr.result);
    assert_eq!(t.push.pushes.lock().unwrap().len(), 1);
    // 本文に出てこない画像は、説明の末尾に印を足す
    let body: serde_json::Value =
        serde_json::from_str(t.rec.sent().last().unwrap().body.as_deref().unwrap()).unwrap();
    assert_eq!(body["body"], format!("説明\n\n{MARK}"));
    assert!(dr.result.unwrap().contains("手で貼る画像 1 枚"));
    assert_no_upload(&t.rec);
}

/// base を取ってくる試験の舞台: 手元（main・作業中の feat/b）と、main が 1 つ進んだ偽物の GitHub。
/// `conflict` なら GitHub の main が feat/b と同じ行を変える（架空の PR #50）。
struct BaseStage {
    t: T,
    local: tempfile::TempDir,
    _remote: tempfile::TempDir,
    fid: i64,
    remote_main: String,
}

fn base_stage(conflict: bool) -> BaseStage {
    let local = tempfile::tempdir().unwrap();
    let ld = local.path();
    gitc(ld, &["init", "-q", "-b", "main"]);
    std::fs::write(ld.join("a.txt"), "1\n2\n3\n").unwrap();
    gitc(ld, &["add", "."]);
    gitc(ld, &["commit", "-q", "-m", "base"]);
    gitc(ld, &["checkout", "-q", "-b", "feat/b"]);
    std::fs::write(ld.join("a.txt"), "1\nこちら\n3\n").unwrap();
    gitc(ld, &["commit", "-q", "-am", "こちらの直し（Epic #7）"]);
    let remote = tempfile::tempdir().unwrap();
    let rd = remote.path().join("r");
    gitc(
        remote.path(),
        &["clone", "-q", &ld.display().to_string(), "r"],
    );
    gitc(&rd, &["checkout", "-q", "main"]);
    if conflict {
        std::fs::write(rd.join("a.txt"), "1\nGitHub\n3\n").unwrap();
    } else {
        std::fs::write(rd.join("z.txt"), "z\n").unwrap();
        gitc(&rd, &["add", "."]);
    }
    gitc(&rd, &["commit", "-q", "-am", "相関図の直し (#50)"]);
    let remote_main = gitc(&rd, &["rev-parse", "HEAD"]);
    let ls = ld.canonicalize().unwrap().display().to_string();
    let t = setup(on(|g| g.create_pr = true), FeatureState::InReview, false);
    *t.push.remote.lock().unwrap() = Some(rd);
    let b = &t.hub.board;
    let p = b
        .create_project(&NewProject {
            name: "q".into(),
            dir: ls.clone(),
            ..Default::default()
        })
        .unwrap();
    b.set_project_github(p.id, &on(|g| g.create_pr = true))
        .unwrap();
    let trunk = b
        .add_feature(&NewFeature {
            project_id: Some(p.id),
            repo: ls.clone(),
            name: "main".into(),
            kind: Some(FeatureKind::Trunk),
            ..Default::default()
        })
        .unwrap();
    let f = b
        .add_feature(&NewFeature {
            project_id: Some(p.id),
            repo: ls,
            name: "feat/b".into(),
            parent_id: Some(trunk.id),
            ..Default::default()
        })
        .unwrap();
    BaseStage {
        t,
        local,
        _remote: remote,
        fid: f.id,
        remote_main,
    }
}

#[test]
fn draft_sync_fetches_base_fast_forwards_local_and_tells_main_with_triage() {
    let mut s = base_stage(true);
    let b = &s.t.hub.board;
    let f = b.get_feature(s.fid).unwrap();
    base_sync::request(b, &f, base_sync::SyncWhy::Draft, None).unwrap();
    s.t.hub.tick(1_000_000);
    // GitHub の main を ccc2 の ref に取ってきた
    let spec = s.t.push.fetches.lock().unwrap().last().cloned().unwrap();
    assert!(
        spec.refspecs[0].starts_with("+refs/heads/main:refs/ccc/")
            && spec.refspecs[0].ends_with("/github/main"),
        "{:?}",
        spec.refspecs
    );
    // 手元の main（どこにも開かれていない）は GitHub の先頭まで早送りした
    assert_eq!(gitc(s.local.path(), &["rev-parse", "main"]), s.remote_main);
    let b = &s.t.hub.board;
    let st = base_sync::load(b, s.fid).unwrap();
    assert_eq!(st.local_state, base_sync::LocalState::Advanced { n: 1 });
    assert_eq!(st.behind, 1);
    assert!(st.triage.is_some());
    assert!(base_sync::pending(b, s.fid).is_none(), "頼みは消す");
    let last = messages(&s.t.hub)
        .into_iter()
        .rfind(|m| m.body.contains("PR の下書き"))
        .unwrap();
    assert!(last.notify_main > 0);
    assert!(
        last.body.contains("1 コミット遅れて")
            && last.body.contains("衝突の見立て")
            && last.body.contains("PR #50 の"),
        "{}",
        last.body
    );
    assert_no_token(&s.t.hub);
}

#[test]
fn approved_create_is_stopped_when_the_fetched_base_conflicts() {
    let mut s = base_stage(true);
    let b = &s.t.hub.board;
    let d = b
        .add_pr_draft(&NewPrDraft {
            feature_id: s.fid,
            kind: Some(DraftKind::Create),
            title: "B".into(),
            base: Some("main".into()),
            author: "main".into(),
            ..Default::default()
        })
        .unwrap();
    *s.t.push.head.lock().unwrap() = Some("x".into());
    b.approve_pr_drafts(s.fid, &[d.id], false).unwrap();
    s.t.hub.tick(1_000_000);
    let dr = s.t.hub.board.get_pr_draft(d.id).unwrap();
    assert_eq!(dr.state, DraftState::Failed);
    let why = dr.result.unwrap_or_default();
    assert!(
        why.contains("止めました") && why.contains("衝突の見立て"),
        "{why}"
    );
    assert!(s.t.push.pushes.lock().unwrap().is_empty(), "push しない");
    assert_eq!(s.t.rec.writes(), 0, "PR を作らない");
}

#[test]
fn approved_create_goes_on_when_base_is_followed_and_notes_unverified_fetch() {
    // 衝突しない遅れ: 作る。結果に遅れを書く
    let mut s = base_stage(false);
    let b = &s.t.hub.board;
    let d = b
        .add_pr_draft(&NewPrDraft {
            feature_id: s.fid,
            kind: Some(DraftKind::Create),
            title: "B".into(),
            base: Some("main".into()),
            author: "main".into(),
            ..Default::default()
        })
        .unwrap();
    *s.t.push.head.lock().unwrap() = Some("x".into());
    b.approve_pr_drafts(s.fid, &[d.id], false).unwrap();
    s.t.rec.reply(Method::Post, &format!("{BASE}/pulls"), Response::json(201, r#"{"id":1,"number":21,"html_url":"https://github.com/example-org/example-repo/pull/21"}"#, &[]));
    s.t.hub.tick(1_000_000);
    let dr = s.t.hub.board.get_pr_draft(d.id).unwrap();
    assert_eq!(dr.state, DraftState::Sent, "{:?}", dr.result);
    let r = dr.result.unwrap_or_default();
    assert!(
        r.contains("1 コミット遅れて") && r.contains("衝突の見込み: なし"),
        "{r}"
    );
    // 取ってこられない（偽物の GitHub が無い）: 確かめられていないことと最後の時刻を出す
    *s.t.push.remote.lock().unwrap() = None;
    let b = &s.t.hub.board;
    let f = b.get_feature(s.fid).unwrap();
    base_sync::request(b, &f, base_sync::SyncWhy::Draft, None).unwrap();
    s.t.hub.tick(1_002_000);
    let st = base_sync::load(&s.t.hub.board, s.fid).unwrap();
    assert!(!st.verified());
    assert!(
        st.last_fetched_at.is_some(),
        "前に取ってきた時刻を覚えている"
    );
    let last = messages(&s.t.hub)
        .into_iter()
        .rfind(|m| m.body.contains("PR の下書き"))
        .unwrap();
    assert!(
        last.body.contains("確かめられていません") && last.body.contains("最後に取ってきた時刻"),
        "{}",
        last.body
    );
}

//! ccc2-github の試験（実際の GitHub・ghtkn には触らない。録画した応答と、偽のコマンドを使う）。

use crate::api::{Api, ApiError, Auth, Etags};
use crate::http::{Method, Recorded, Response};
use crate::remote::{Repo, parse_pr_url};
use crate::secret::{Token, TokenKind, redact};
use crate::source::{
    Ctx, Exec, GhtknIssue, Output, SecretReader, SourceDef, SourceError, fetch, parse_rfc3339,
};
use crate::tokens::{SourceState, Tokens};
use std::cell::Cell;
use std::sync::Mutex;
use std::time::Duration;

const TOKEN: &str = "ghu_SECRETsecretSECRET1234567890";
const TOKEN2: &str = "ghu_SECONDsecondSECOND0987654321";

/// 決めた答えを返す偽のコマンド。呼ばれた引数を覚える。
struct FakeExec {
    replies: Mutex<Vec<(String, Output)>>,
    calls: Mutex<Vec<Vec<String>>>,
}

impl FakeExec {
    fn new(r: &[(&str, i32, &str, &str)]) -> FakeExec {
        FakeExec {
            replies: Mutex::new(
                r.iter()
                    .map(|(cmd, code, out, err)| {
                        (
                            cmd.to_string(),
                            Output {
                                code: Some(*code),
                                stdout: out.to_string(),
                                stderr: err.to_string(),
                            },
                        )
                    })
                    .collect(),
            ),
            calls: Mutex::new(vec![]),
        }
    }
    fn calls(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

impl Exec for FakeExec {
    fn run(
        &self,
        argv: &[String],
        _env: &[(String, String)],
        _stdin: Option<&str>,
        _t: Duration,
    ) -> std::io::Result<Output> {
        self.calls.lock().unwrap().push(argv.to_vec());
        let mut r = self.replies.lock().unwrap();
        match r
            .iter()
            .position(|(c, _)| argv.join(" ").starts_with(c.as_str()))
        {
            Some(i) => Ok(r.remove(i).1),
            None => Err(std::io::Error::new(std::io::ErrorKind::NotFound, "no")),
        }
    }
}

struct Secrets(Vec<(&'static str, &'static str)>);
impl SecretReader for Secrets {
    fn get(&self, name: &str) -> Result<Option<String>, String> {
        Ok(self
            .0
            .iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v.to_string()))
    }
}

fn ctx<'a>(
    exec: &'a dyn Exec,
    secrets: &'a dyn SecretReader,
    env: &'a dyn Fn(&str) -> Option<String>,
) -> Ctx<'a> {
    Ctx {
        exec,
        secrets,
        env,
        transport: None,
        now_ms: 1_000_000,
    }
}

fn no_env(_: &str) -> Option<String> {
    None
}

#[test]
fn redact_hides_token_shapes() {
    let s = format!(
        "error: bad credentials for {TOKEN} and github_pat_11ABCDEFG0123456789_xyz, x_ghp_notatoken"
    );
    let r = redact(&s);
    assert!(!r.contains("SECRET"));
    assert!(!r.contains("11ABCDEFG"));
    assert!(r.contains("ghu_***"));
    assert!(r.contains("github_pat_***"));
    // 語の途中の形は伏せない（短いものも）
    assert!(r.contains("x_ghp_notatoken"));
    assert_eq!(redact("gho_short"), "gho_short");
    assert_eq!(
        redact("日本語 ghp_AAAAAAAAAAAA です"),
        "日本語 ghp_*** です"
    );
}

#[test]
fn token_debug_does_not_show_value() {
    let t = Token::new(TOKEN, Some(5)).unwrap();
    let d = format!("{t:?}");
    assert!(!d.contains("SECRET"), "{d}");
    assert_eq!(t.kind, TokenKind::AppUser);
    assert_eq!(TokenKind::of("github_pat_x"), TokenKind::FineGrainedPat);
    assert_eq!(TokenKind::of("gho_x"), TokenKind::OAuth);
    assert!(Token::new("  ", None).is_none());
    assert!(Token::new("a b", None).is_none());
}

#[test]
fn rfc3339_and_expiry_header() {
    assert_eq!(parse_rfc3339("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(parse_rfc3339("1970-01-01T09:00:00+09:00"), Some(0));
    assert_eq!(
        parse_rfc3339("2026-11-26T00:00:00.5Z"),
        Some(1_795_651_200_500)
    );
    assert_eq!(parse_rfc3339("nope"), None);
    assert_eq!(
        crate::api::parse_expiry_header("2026-11-26 00:00:00 UTC"),
        Some(1_795_651_200_000)
    );
    assert_eq!(
        crate::api::parse_expiry_header("2026-11-26 09:00:00 +0900"),
        Some(1_795_651_200_000)
    );
}

#[test]
fn repos_from_remotes_and_pr_urls() {
    let r = Repo::from_remote("git@github.com:example-org/example-repo.git").unwrap();
    assert_eq!(
        (r.host.as_str(), r.slug().as_str()),
        ("github.com", "example-org/example-repo")
    );
    let r = Repo::from_remote("https://github.com/example-org/example-repo").unwrap();
    assert_eq!(r.slug(), "example-org/example-repo");
    let r = Repo::from_remote("ssh://git@ghe.example.com:22/o/r.git").unwrap();
    assert_eq!(r.host, "ghe.example.com");
    assert_eq!(r.api_base(), "https://ghe.example.com/api/v3");
    assert_eq!(r.graphql_url(), "https://ghe.example.com/api/graphql");
    assert!(Repo::from_remote("/local/path").is_none());
    let (r, n) =
        parse_pr_url("https://github.com/example-org/example-repo/pull/19#discussion").unwrap();
    assert_eq!((r.slug().as_str(), n), ("example-org/example-repo", 19));
    assert!(parse_pr_url("https://github.com/o/r/issues/3").is_none());
}

#[test]
fn sources_gh_ghtkn_command_git_keychain_env() {
    let secrets = Secrets(vec![("github-pat-work", "github_pat_KEYCHAINkeychain123")]);
    let env = |k: &str| (k == "GITHUB_TOKEN").then(|| "ghp_ENVenvENVenv1234".to_string());
    let exec = FakeExec::new(&[
        ("gh auth token", 0, &format!("{TOKEN}\nextra\n"), ""),
        (
            "ghtkn get",
            0,
            &format!(
                r#"{{"access_token":"{TOKEN}","expiration_date":"2026-11-26T08:00:00Z","app_name":"work"}}"#
            ),
            "",
        ),
        ("op read", 0, "gho_COMMANDcommand123\n", ""),
        (
            "git credential fill",
            0,
            "protocol=https\nhost=github.com\nusername=x\npassword=gho_GITgitGITgit123\npassword_expiry_utc=1800000000\n",
            "",
        ),
    ]);
    let c = ctx(&exec, &secrets, &env);
    let t = fetch(
        &SourceDef::Gh {
            host: "github.com".into(),
        },
        &c,
    )
    .unwrap()
    .token;
    assert_eq!(t.secret(), TOKEN);
    let def: SourceDef = serde_json::from_str(r#"{"type":"ghtkn","app":"work"}"#).unwrap();
    let t = fetch(&def, &c).unwrap().token;
    assert_eq!(t.expires_at, parse_rfc3339("2026-11-26T08:00:00Z"));
    let def: SourceDef =
        serde_json::from_str(r#"{"type":"command","argv":["op","read","-n","op://x"]}"#).unwrap();
    assert_eq!(fetch(&def, &c).unwrap().token.kind, TokenKind::OAuth);
    let def: SourceDef = serde_json::from_str(r#"{"type":"git_credential"}"#).unwrap();
    assert_eq!(
        fetch(&def, &c).unwrap().token.expires_at,
        Some(1_800_000_000_000)
    );
    let def: SourceDef =
        serde_json::from_str(r#"{"type":"keychain","secret":"github-pat-work"}"#).unwrap();
    assert_eq!(
        fetch(&def, &c).unwrap().token.kind,
        TokenKind::FineGrainedPat
    );
    let def: SourceDef = serde_json::from_str(r#"{"type":"env"}"#).unwrap();
    assert_eq!(fetch(&def, &c).unwrap().token.kind, TokenKind::ClassicPat);
    let def: SourceDef = serde_json::from_str(r#"{"type":"keychain","secret":"missing"}"#).unwrap();
    assert!(matches!(fetch(&def, &c), Err(SourceError::NeedsLogin(_))));
}

#[test]
fn source_failures_are_classified_and_redacted() {
    let secrets = Secrets(vec![]);
    let exec = FakeExec::new(&[
        (
            "gh auth token",
            1,
            "",
            "You are not logged into any GitHub hosts. To log in, run: gh auth login",
        ),
        (
            "ghtkn get",
            1,
            "",
            "\u{1b}[31mERROR\u{1b}[0m the ghtkn agent is locked; run ghtkn agent unlock",
        ),
        ("ghtkn get", 1, "", "the ghtkn agent is not running"),
        ("ghtkn get", 1, "", "token not found. run ghtkn auth"),
        ("op read", 2, "", &format!("boom {TOKEN}")),
    ]);
    let c = ctx(&exec, &secrets, &no_env);
    assert!(matches!(
        fetch(
            &SourceDef::Gh {
                host: "github.com".into()
            },
            &c
        ),
        Err(SourceError::NeedsLogin(_))
    ));
    let gt: SourceDef = serde_json::from_str(r#"{"type":"ghtkn"}"#).unwrap();
    assert!(matches!(
        fetch(&gt, &c),
        Err(SourceError::Ghtkn(GhtknIssue::Locked, _))
    ));
    assert!(matches!(
        fetch(&gt, &c),
        Err(SourceError::Ghtkn(GhtknIssue::NotRunning, _))
    ));
    assert!(matches!(
        fetch(&gt, &c),
        Err(SourceError::Ghtkn(GhtknIssue::NeedsAuth, _))
    ));
    let def: SourceDef =
        serde_json::from_str(r#"{"type":"command","argv":["op","read"]}"#).unwrap();
    let e = fetch(&def, &c).unwrap_err().to_string();
    assert!(!e.contains("SECRET") && e.contains("ghu_***"), "{e}");
    // 無いコマンド
    assert!(matches!(fetch(&gt, &c), Err(SourceError::NotFound(_))));
}

#[test]
fn ghtkn_refresh_warning_is_surfaced() {
    let exec = FakeExec::new(&[(
        "ghtkn get",
        0,
        &format!(r#"{{"access_token":"{TOKEN}"}}"#),
        "WARN failed to refresh the token. The refresh token may have been leaked; treat this as a security incident",
    )]);
    let secrets = Secrets(vec![]);
    let c = ctx(&exec, &secrets, &no_env);
    let tokens = Tokens::new();
    let gt: SourceDef = serde_json::from_str(r#"{"type":"ghtkn"}"#).unwrap();
    tokens.get("work", &gt, &c).unwrap();
    let w = tokens.take_warnings();
    assert_eq!(w.len(), 1);
    assert!(w[0].1.contains("leaked"));
    assert!(tokens.take_warnings().is_empty());
}

#[test]
fn tokens_are_cached_until_expiry_and_login_marks_stop() {
    let secrets = Secrets(vec![]);
    let exec = FakeExec::new(&[
        ("gh auth token", 0, TOKEN, ""),
        ("gh auth token", 0, TOKEN2, ""),
        ("gh auth token", 0, TOKEN2, ""),
    ]);
    let tokens = Tokens::new();
    let def = SourceDef::Gh {
        host: "github.com".into(),
    };
    let mut c = ctx(&exec, &secrets, &no_env);
    assert_eq!(tokens.get("default", &def, &c).unwrap().secret(), TOKEN);
    // 期限が分からないものは 5 分覚える
    c.now_ms += 299_000;
    assert_eq!(tokens.get("default", &def, &c).unwrap().secret(), TOKEN);
    assert_eq!(exec.calls(), 1);
    c.now_ms += 2_000;
    assert_eq!(tokens.get("default", &def, &c).unwrap().secret(), TOKEN2);
    assert!(tokens.state("default").is_ok());
    // 状態の JSON にトークンが入らない
    let st = serde_json::to_string(&tokens.state("default")).unwrap();
    assert!(!st.contains("SECOND"), "{st}");
    // 再ログインが要る印: 人間がやり直すまで取りに行かない
    tokens.mark_needs_login("default", "gh auth login", c.now_ms);
    assert!(matches!(
        tokens.get("default", &def, &c),
        Err(SourceError::NeedsLogin(_))
    ));
    assert_eq!(exec.calls(), 2);
    tokens.reset("default");
    assert!(tokens.get("default", &def, &c).is_ok());
    assert_eq!(exec.calls(), 3);
}

#[test]
fn tokens_with_expiry_are_refreshed_ten_minutes_before() {
    let secrets = Secrets(vec![]);
    let exec = FakeExec::new(&[
        (
            "ghtkn get",
            0,
            &format!(r#"{{"access_token":"{TOKEN}","expiration_date":"1970-01-01T01:00:00Z"}}"#),
            "",
        ),
        (
            "ghtkn get",
            0,
            &format!(r#"{{"access_token":"{TOKEN2}","expiration_date":"1970-01-01T09:00:00Z"}}"#),
            "",
        ),
    ]);
    let tokens = Tokens::new();
    let def: SourceDef = serde_json::from_str(r#"{"type":"ghtkn"}"#).unwrap();
    let mut c = ctx(&exec, &secrets, &no_env);
    c.now_ms = 0;
    assert_eq!(tokens.get("w", &def, &c).unwrap().secret(), TOKEN);
    c.now_ms = 49 * 60_000;
    assert_eq!(tokens.get("w", &def, &c).unwrap().secret(), TOKEN);
    c.now_ms = 51 * 60_000;
    assert_eq!(tokens.get("w", &def, &c).unwrap().secret(), TOKEN2);
}

/// 試験の Auth: 決めた順にトークンを返す。
struct FakeAuth {
    tokens: Mutex<Vec<&'static str>>,
    invalidated: Cell<u32>,
    login: Cell<bool>,
    revoked: std::cell::RefCell<Option<Option<String>>>,
}
// 試験は 1 つのスレッドで使う
unsafe impl Sync for FakeAuth {}

impl FakeAuth {
    fn new(t: &[&'static str]) -> FakeAuth {
        FakeAuth {
            tokens: Mutex::new(t.to_vec()),
            invalidated: Cell::new(0),
            login: Cell::new(false),
            revoked: Default::default(),
        }
    }
}

impl Auth for FakeAuth {
    fn token(&self) -> Result<Token, ApiError> {
        let mut t = self.tokens.lock().unwrap();
        let v = if t.len() > 1 { t.remove(0) } else { t[0] };
        Ok(Token::new(v, None).unwrap())
    }
    fn invalidate(&self) {
        self.invalidated.set(self.invalidated.get() + 1);
    }
    fn needs_login(&self) {
        self.login.set(true);
    }
    fn revoked(&self, sso_url: Option<&str>) {
        *self.revoked.borrow_mut() = Some(sso_url.map(str::to_string));
    }
}

fn repo() -> Repo {
    Repo::parse_slug("github.com", "example-org/example-repo").unwrap()
}

const PR_JSON: &str = r#"{"number":19,"state":"open","merged":false,"draft":false,"title":"Add chat UI","html_url":"https://github.com/example-org/example-repo/pull/19","head":{"ref":"feat/chat-ui","sha":"abc123"},"base":{"ref":"main"},"user":{"login":"alice"}}"#;

#[test]
fn etag_reads_return_cached_body_on_304() {
    let t = Recorded::new();
    let url = "https://api.github.com/repos/example-org/example-repo/pulls/19";
    t.reply(
        Method::Get,
        url,
        Response::json(200, PR_JSON, &[("ETag", "\"e1\"")]),
    );
    t.reply(Method::Get, url, Response::json(304, "", &[]));
    let auth = FakeAuth::new(&[TOKEN]);
    let etags = Etags::new();
    let api = Api {
        transport: &t,
        auth: &auth,
        etags: &etags,
        now_ms: 0,
    };
    let (pr, changed) = api.pull(&repo(), 19).unwrap();
    assert!(changed);
    assert_eq!(
        (pr.number, pr.head_ref.as_str(), pr.head_sha.as_str()),
        (19, "feat/chat-ui", "abc123")
    );
    let (pr2, changed) = api.pull(&repo(), 19).unwrap();
    assert!(!changed);
    assert_eq!(pr2, pr);
    let sent = t.sent();
    assert_eq!(sent[0].if_none_match, None);
    assert_eq!(sent[1].if_none_match.as_deref(), Some("\"e1\""));
    assert!(sent.iter().all(|s| s.authorized));
}

#[test]
fn unauthorized_is_retried_once_then_needs_login() {
    let t = Recorded::new();
    let url = "https://api.github.com/repos/example-org/example-repo/pulls/19";
    t.reply(
        Method::Get,
        url,
        Response::json(401, r#"{"message":"Bad credentials"}"#, &[]),
    );
    t.reply(Method::Get, url, Response::json(200, PR_JSON, &[]));
    let auth = FakeAuth::new(&[TOKEN, TOKEN2]);
    let etags = Etags::new();
    let api = Api {
        transport: &t,
        auth: &auth,
        etags: &etags,
        now_ms: 0,
    };
    assert!(api.pull(&repo(), 19).is_ok());
    assert_eq!(auth.invalidated.get(), 1);
    assert!(!auth.login.get());

    let t = Recorded::new();
    t.reply(Method::Get, url, Response::json(401, "{}", &[]));
    t.reply(Method::Get, url, Response::json(401, "{}", &[]));
    let auth = FakeAuth::new(&[TOKEN, TOKEN2]);
    let api = Api {
        transport: &t,
        auth: &auth,
        etags: &etags,
        now_ms: 0,
    };
    let e = api.pull(&repo(), 19).unwrap_err();
    assert_eq!(e, ApiError::Unauthorized);
    assert!(auth.login.get());
    assert_eq!(t.sent().len(), 2);
}

#[test]
fn forbidden_and_rate_limits_are_told_apart() {
    let url = "https://api.github.com/repos/example-org/example-repo/issues/19/comments";
    let t = Recorded::new();
    t.reply(
        Method::Post,
        url,
        Response::json(
            403,
            r#"{"message":"Resource not accessible by integration"}"#,
            &[(
                "X-Accepted-GitHub-Permissions",
                "issues=write; pull_requests=write",
            )],
        ),
    );
    t.reply(
        Method::Post,
        url,
        Response::json(
            403,
            r#"{"message":"API rate limit exceeded"}"#,
            &[
                ("x-ratelimit-remaining", "0"),
                ("x-ratelimit-reset", "2000"),
            ],
        ),
    );
    t.reply(
        Method::Post,
        url,
        Response::json(429, "{}", &[("retry-after", "30")]),
    );
    let auth = FakeAuth::new(&[TOKEN]);
    let etags = Etags::new();
    let api = Api {
        transport: &t,
        auth: &auth,
        etags: &etags,
        now_ms: 1_000,
    };
    match api.comment(&repo(), 19, "x").unwrap_err() {
        ApiError::Forbidden { needed, message } => {
            assert_eq!(needed.as_deref(), Some("issues=write; pull_requests=write"));
            assert!(message.contains("not accessible"));
        }
        e => panic!("{e:?}"),
    }
    assert_eq!(
        api.comment(&repo(), 19, "x").unwrap_err(),
        ApiError::RateLimited { until: 2_000_000 }
    );
    assert_eq!(
        api.comment(&repo(), 19, "x").unwrap_err(),
        ApiError::RateLimited { until: 31_000 }
    );
}

const THREADS_JSON: &str = r#"{"data":{"repository":{"pullRequest":{"reviewThreads":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[
 {"id":"PRRT_1","isResolved":false,"isOutdated":true,"path":"src/chat.rs","line":null,"originalLine":120,"viewerCanReply":true,"viewerCanResolve":true,
  "comments":{"nodes":[{"databaseId":1001,"author":{"login":"reviewer"},"body":"ここで unwrap しないでください","createdAt":"2026-11-26T00:00:00Z","diffHunk":"@@ -1 +1 @@\n-a\n+b"},{"databaseId":1003,"author":{"login":"review-helper","__typename":"Bot"},"body":"自動の指摘","createdAt":"2026-11-26T00:01:00Z","diffHunk":""}]}},
 {"id":"PRRT_2","isResolved":true,"isOutdated":false,"path":"README.md","line":3,"originalLine":3,"viewerCanReply":true,"viewerCanResolve":false,
  "comments":{"nodes":[{"databaseId":1002,"author":null,"body":"typo","createdAt":"2026-11-26T00:00:00Z","diffHunk":""}]}}
]}}}}}"#;

#[test]
fn threads_are_read_from_graphql() {
    let t = Recorded::new();
    t.reply(
        Method::Post,
        "https://api.github.com/graphql",
        Response::json(200, THREADS_JSON, &[]),
    );
    let auth = FakeAuth::new(&[TOKEN]);
    let etags = Etags::new();
    let api = Api {
        transport: &t,
        auth: &auth,
        etags: &etags,
        now_ms: 0,
    };
    let th = api.threads(&repo(), 19).unwrap();
    assert_eq!(th.len(), 2);
    assert_eq!(
        (th[0].line, th[0].outdated, th[0].resolved),
        (Some(120), true, false)
    );
    assert_eq!(th[0].comments[0].id, 1001);
    assert_eq!(th[1].comments[0].author, "ghost");
    // GraphQL は bot の名前に [bot] を付けないので、REST とそろえて付ける（名前は架空のもの）
    assert_eq!(th[0].comments[1].author, "review-helper[bot]");
    let body = t.sent()[0].body.clone().unwrap();
    assert!(body.contains("reviewThreads") && !body.contains("mutation"));
    assert_eq!(t.writes(), 0);
}

#[test]
fn writes_reply_comment_resolve_create() {
    let r = repo();
    let t = Recorded::new();
    t.reply(
        Method::Post,
        &r.rest("/pulls/19/comments/1001/replies"),
        Response::json(201, r#"{"id":5,"html_url":"https://github.com/x#r5"}"#, &[]),
    );
    t.reply(
        Method::Post,
        "https://api.github.com/graphql",
        Response::json(
            200,
            r#"{"data":{"resolveReviewThread":{"thread":{"isResolved":true}}}}"#,
            &[],
        ),
    );
    t.reply(Method::Post, &r.rest("/pulls"), Response::json(201, r#"{"id":9,"number":21,"html_url":"https://github.com/example-org/example-repo/pull/21"}"#, &[]));
    let auth = FakeAuth::new(&[TOKEN]);
    let etags = Etags::new();
    let api = Api {
        transport: &t,
        auth: &auth,
        etags: &etags,
        now_ms: 0,
    };
    assert_eq!(api.reply(&r, 19, 1001, "直しました").unwrap().id, 5);
    api.resolve(&r, "PRRT_1").unwrap();
    let c = api
        .create_pull(&r, "feat/b", "feat/a", "B", "説明", false)
        .unwrap();
    assert_eq!(c.number, Some(21));
    let sent = t.sent();
    assert!(
        sent[2]
            .body
            .as_deref()
            .unwrap()
            .contains(r#""base":"feat/a""#)
    );
    assert_eq!(t.writes(), 3);
}

#[test]
fn request_debug_and_errors_do_not_leak_token() {
    let t = Recorded::new();
    let auth = FakeAuth::new(&[TOKEN]);
    let etags = Etags::new();
    let api = Api {
        transport: &t,
        auth: &auth,
        etags: &etags,
        now_ms: 0,
    };
    // 録画に無い要求（通信の失敗）の文
    let e = api.pull(&repo(), 1).unwrap_err().to_string();
    assert!(!e.contains("SECRET"), "{e}");
    let req = crate::http::Request {
        method: Method::Get,
        url: "u".into(),
        headers: vec![("Authorization".into(), format!("Bearer {TOKEN}"))],
        body: None,
    };
    assert!(!format!("{req:?}").contains("SECRET"));
    // GitHub の文にトークンが入っていても伏せる
    let t = Recorded::new();
    t.reply(
        Method::Get,
        "https://api.github.com*",
        Response::json(422, &format!(r#"{{"message":"bad {TOKEN}"}}"#), &[]),
    );
    let api = Api {
        transport: &t,
        auth: &auth,
        etags: &etags,
        now_ms: 0,
    };
    let e = api.pull(&repo(), 1).unwrap_err().to_string();
    assert!(!e.contains("SECRET") && e.contains("ghu_***"), "{e}");
}

#[test]
fn ghtkn_socket_path_and_status() {
    let home = std::path::Path::new("/Users/user");
    let env = |k: &str| (k == "XDG_CACHE_HOME").then(|| "/c".to_string());
    assert_eq!(
        crate::ghtkn::socket_path(&env, home),
        std::path::PathBuf::from("/c/ghtkn/agent.sock")
    );
    assert_eq!(
        crate::ghtkn::socket_path(&no_env, home),
        home.join(".cache/ghtkn/agent.sock")
    );
    let st = crate::ghtkn::parse_status(r#"{"ok":true,"locked":false,"initialized":true,"version":"0.4.2","protocol_version":1,"refresh_token_enabled":true}"#).unwrap();
    assert!(!st.locked && st.refresh_token_enabled);
    // omitempty: unlock 済みの agent は locked を返さない（架空の値）
    let st = crate::ghtkn::parse_status(r#"{"protocol_version":1,"version":"0.0.1","ok":true,"count":1,"initialized":true,"refresh_token_enabled":true,"refresh_token_ttl":3600}"#).unwrap();
    assert!(!st.locked && st.initialized && st.refresh_token_enabled);
    // false の項目はすべて省かれる
    let st =
        crate::ghtkn::parse_status(r#"{"protocol_version":1,"ok":true,"locked":true}"#).unwrap();
    assert!(st.locked && !st.initialized && !st.refresh_token_enabled);
    assert_eq!(
        crate::ghtkn::parse_status(r#"{"ok":true,"protocol_version":2}"#),
        Err(crate::ghtkn::StatusError::Unsupported(2))
    );
    assert_eq!(
        crate::ghtkn::parse_cli_version("ghtkn version 0.4.2 (abc)"),
        Some("0.4.2".into())
    );
}

#[test]
fn ghtkn_status_over_a_fake_socket() {
    use std::io::{BufRead, BufReader, Write};
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("a.sock");
    assert_eq!(
        crate::ghtkn::status(&sock),
        Err(crate::ghtkn::StatusError::NotRunning)
    );
    let l = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    let h = std::thread::spawn(move || {
        let (s, _) = l.accept().unwrap();
        let mut r = BufReader::new(s.try_clone().unwrap());
        let mut line = String::new();
        r.read_line(&mut line).unwrap();
        let mut s = s;
        s.write_all(b"{\"ok\":true,\"locked\":true,\"initialized\":false,\"version\":\"0.4.2\",\"protocol_version\":1}\n").unwrap();
        line
    });
    let st = crate::ghtkn::status(&sock).unwrap();
    assert!(st.locked && !st.initialized);
    let req = h.join().unwrap();
    // 送るのは STATUS だけ
    assert!(
        req.contains("\"STATUS\"") && !req.contains("passphrase"),
        "{req}"
    );
}

#[test]
fn device_flow_output_is_parsed() {
    let text = "\u{1b}[1mCopy your one-time code: ABCD-1234\u{1b}[0m\nThis code is valid until 2026-11-26T00:15:00Z\nhttps://github.com/login/device?skip_account_picker=true\n";
    let d = crate::ghtkn::parse_device_flow(text).unwrap();
    assert_eq!(d.code, "ABCD-1234");
    assert_eq!(
        d.url,
        "https://github.com/login/device?skip_account_picker=true"
    );
    assert_eq!(d.expires_at, parse_rfc3339("2026-11-26T00:15:00Z"));
    assert!(crate::ghtkn::parse_device_flow("waiting").is_none());
}

#[test]
fn unlock_results_are_classified() {
    use crate::ghtkn::{UnlockResult, classify_for_test};
    assert_eq!(
        classify_for_test(Some(0), "Enter passphrase:\nunlocked", false),
        UnlockResult::Unlocked
    );
    assert_eq!(
        classify_for_test(Some(1), "Enter passphrase:\nincorrect passphrase", false),
        UnlockResult::Incorrect
    );
    assert_eq!(
        classify_for_test(Some(1), "x", true),
        UnlockResult::RefreshPrompt
    );
    assert!(matches!(
        classify_for_test(Some(1), "boom", false),
        UnlockResult::Failed(_)
    ));
}

/// pty の中の偽の ghtkn（シェルの script）に、パスフレーズを書けるか。
#[test]
fn unlock_writes_passphrase_to_a_pty() {
    use crate::ghtkn::{UnlockResult, unlock_with_args};
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("fake-ghtkn");
    std::fs::write(
        &script,
        "#!/bin/sh\n[ -t 0 ] || { echo 'a terminal is required'; exit 2; }\nstty -echo\nprintf 'Enter passphrase: '\nread p\nprintf 'Confirm passphrase: '\nread q\nstty echo\necho\nif [ \"$p\" = \"right horse\" ] && [ \"$q\" = \"$p\" ]; then echo 'agent unlocked'; exit 0; fi\necho 'incorrect passphrase'; exit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut pass = "right horse".to_string();
    assert_eq!(
        unlock_with_args(&script, &mut pass, &[]),
        UnlockResult::Unlocked
    );
    // 書いたら塗りつぶす
    assert!(pass.is_empty());
    let mut pass = "wrong".to_string();
    assert_eq!(
        unlock_with_args(&script, &mut pass, &[]),
        UnlockResult::Incorrect
    );
}

#[test]
fn push_args_drop_other_helpers_and_never_carry_token() {
    let spec = crate::push::PushSpec {
        dir: ".".into(),
        url: "https://github.com/example-org/example-repo.git".into(),
        local: "feat/a".into(),
        remote: "feat/a".into(),
        lease: Some("abc".into()),
    };
    let a = spec.args(std::path::Path::new(
        "/Applications/ccc2.app/Contents/MacOS/ccc2",
    ));
    let joined = a.join(" ");
    assert!(joined.contains("credential.helper= "));
    assert!(joined.contains("credential.https://github.com.helper="));
    assert!(joined.contains("github-credential"));
    assert!(joined.contains("--force-with-lease=refs/heads/feat/a:abc"));
    assert!(!joined.contains("ghu_"));
}

/// 手元の bare リポジトリへ push する（file:// なので資格情報は使われないが、helper の設定で git が壊れないことを確かめる）。
#[test]
fn push_to_a_local_bare_repository() {
    let dir = tempfile::tempdir().unwrap();
    let run = |args: &[&str], cwd: &std::path::Path| {
        let o = std::process::Command::new("git")
            .args(args)
            .current_dir(cwd)
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
    };
    let bare = dir.path().join("remote.git");
    let work = dir.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    run(
        &["init", "--bare", "-q", bare.to_str().unwrap()],
        dir.path(),
    );
    run(&["init", "-q", "-b", "feat/a"], &work);
    run(
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "commit",
            "--allow-empty",
            "-q",
            "-m",
            "x",
        ],
        &work,
    );
    let spec = crate::push::PushSpec {
        dir: work,
        url: format!("file://{}", bare.display()),
        local: "feat/a".into(),
        remote: "feat/a".into(),
        lease: None,
    };
    let token = Token::new(TOKEN, None).unwrap();
    let r = crate::push::push(
        std::path::Path::new("git"),
        std::path::Path::new("/bin/false"),
        &token,
        &spec,
        Duration::from_secs(30),
    );
    assert!(r.is_ok(), "{r:?}");
    assert!(!r.unwrap().contains("SECRET"));
    let o = std::process::Command::new("git")
        .args(["--git-dir", bare.to_str().unwrap(), "rev-parse", "feat/a"])
        .output()
        .unwrap();
    assert!(o.status.success());
}

#[test]
fn source_state_label_has_no_secret() {
    let st = SourceState::Ok {
        kind: TokenKind::AppUser.label().into(),
        expires_at: None,
        at: 0,
    };
    assert!(st.label().contains("ghu_"));
    assert!(!st.label().contains("SECRET"));
}

#[test]
fn app_jwt_rejects_bad_keys() {
    assert!(
        crate::source::app_jwt(
            "1",
            "-----BEGIN RSA PRIVATE KEY-----\nAAAA\n-----END RSA PRIVATE KEY-----",
            0
        )
        .is_err()
    );
}

const SAML_403: &str = r#"{"message":"Resource protected by organization SAML enforcement. Your token's access was revoked by the organization."}"#;

#[test]
fn revoked_token_403_is_retried_once_with_a_new_token() {
    let url = "https://api.github.com/repos/example-org/example-repo/pulls/19";
    // 403（SAML の取り消し）→ 捨てて取り直す → 通る
    let t = Recorded::new();
    t.reply(Method::Get, url, Response::json(403, SAML_403, &[]));
    t.reply(Method::Get, url, Response::json(200, PR_JSON, &[]));
    let auth = FakeAuth::new(&[TOKEN, TOKEN2]);
    let etags = Etags::new();
    let api = Api {
        transport: &t,
        auth: &auth,
        etags: &etags,
        now_ms: 0,
    };
    assert!(api.pull(&repo(), 19).is_ok());
    assert_eq!(auth.invalidated.get(), 1);
    assert!(!auth.login.get());
    assert!(auth.revoked.borrow().is_none());
    assert_eq!(t.sent().len(), 2);

    // 取り直しても 403 → Forbidden（同じ形で何度も試さない）。案内に取り直すことを書き、トークンは出さない
    let t = Recorded::new();
    t.reply(Method::Get, url, Response::json(403, SAML_403, &[]));
    t.reply(Method::Get, url, Response::json(403, SAML_403, &[]));
    let auth = FakeAuth::new(&[TOKEN, TOKEN2]);
    let api = Api {
        transport: &t,
        auth: &auth,
        etags: &etags,
        now_ms: 0,
    };
    let e = api.pull(&repo(), 19).unwrap_err();
    assert!(matches!(e, ApiError::Forbidden { .. }), "{e:?}");
    assert_eq!(auth.invalidated.get(), 1);
    assert_eq!(t.sent().len(), 2);
    // 取り直しても同じなら、取り方に「取り消された」と知らせる（見出しが無ければ SSO の URL は無し）
    assert_eq!(*auth.revoked.borrow(), Some(None));
    let text = e.to_string();
    assert!(
        text.contains("SSO") && text.contains("ログインし直す（revoke → auth）"),
        "{text}"
    );
    assert!(!text.contains(TOKEN) && !text.contains(TOKEN2));

    // X-GitHub-SSO の見出しだけでも取り直す
    let t = Recorded::new();
    t.reply(
        Method::Get,
        url,
        Response::json(
            403,
            r#"{"message":"Forbidden"}"#,
            &[(
                "X-GitHub-SSO",
                "required; url=https://github.com/orgs/example-org/sso",
            )],
        ),
    );
    t.reply(Method::Get, url, Response::json(200, PR_JSON, &[]));
    let auth = FakeAuth::new(&[TOKEN, TOKEN2]);
    let api = Api {
        transport: &t,
        auth: &auth,
        etags: &etags,
        now_ms: 0,
    };
    assert!(api.pull(&repo(), 19).is_ok());
    assert_eq!(auth.invalidated.get(), 1);
}

#[test]
fn plain_forbidden_and_rate_limit_403_are_not_retried() {
    let url = "https://api.github.com/repos/example-org/example-repo/pulls/19";
    for res in [
        // ふつうの権限の不足
        Response::json(
            403,
            r#"{"message":"Resource not accessible by integration"}"#,
            &[],
        ),
        // rate limit（文に revoked などが無くても、見出しで rate limit と分かる）
        Response::json(
            403,
            r#"{"message":"API rate limit exceeded"}"#,
            &[
                ("x-ratelimit-remaining", "0"),
                ("x-ratelimit-reset", "2000"),
            ],
        ),
    ] {
        let t = Recorded::new();
        t.reply(Method::Get, url, res);
        t.reply(Method::Get, url, Response::json(200, PR_JSON, &[]));
        let auth = FakeAuth::new(&[TOKEN, TOKEN2]);
        let etags = Etags::new();
        let api = Api {
            transport: &t,
            auth: &auth,
            etags: &etags,
            now_ms: 0,
        };
        let e = api.pull(&repo(), 19).unwrap_err();
        assert!(
            matches!(e, ApiError::Forbidden { .. } | ApiError::RateLimited { .. }),
            "{e:?}"
        );
        assert_eq!(auth.invalidated.get(), 0);
        assert_eq!(t.sent().len(), 1);
        assert!(!e.to_string().contains("SSO"));
    }
}

#[test]
fn token_revoked_matches_only_revocation_messages() {
    assert!(crate::api::token_revoked(SAML_403));
    assert!(!crate::api::token_revoked(
        "Resource not accessible by integration"
    ));
    assert!(!crate::api::token_revoked(
        "Must have admin rights to Repository."
    ));
}

#[test]
fn sso_url_is_read_from_the_header() {
    use crate::api::sso_url;
    assert_eq!(
        sso_url("required; url=https://github.com/orgs/example-org/sso?authorization_request=X")
            .as_deref(),
        Some("https://github.com/orgs/example-org/sso?authorization_request=X")
    );
    assert_eq!(sso_url("partial-results; organizations=1,2"), None);
    assert_eq!(sso_url("required; url=http://example.com/sso"), None);
}

#[test]
fn second_saml_403_passes_the_sso_url_to_the_source() {
    let url = "https://api.github.com/repos/example-org/example-repo/pulls/19";
    let sso = "https://github.com/orgs/example-org/sso?authorization_request=X";
    let t = Recorded::new();
    for _ in 0..2 {
        t.reply(
            Method::Get,
            url,
            Response::json(
                403,
                SAML_403,
                &[("X-GitHub-SSO", &format!("required; url={sso}"))],
            ),
        );
    }
    let auth = FakeAuth::new(&[TOKEN, TOKEN2]);
    let etags = Etags::new();
    let api = Api {
        transport: &t,
        auth: &auth,
        etags: &etags,
        now_ms: 0,
    };
    assert!(api.pull(&repo(), 19).is_err());
    assert_eq!(*auth.revoked.borrow(), Some(Some(sso.to_string())));
}

#[test]
fn revoked_state_stops_the_source_until_reset() {
    let tokens = Tokens::new();
    tokens.mark_revoked("work", Some("https://github.com/orgs/example-org/sso"), 5);
    let st = tokens.state("work");
    assert_eq!(st.class(), "revoked");
    assert!(st.label().contains("SSO"));
    // 印がある間は取りに行かない
    let exec = FakeExec::new(&[("gh", 0, TOKEN, "")]);
    let sec = Secrets(vec![]);
    let def = SourceDef::Gh {
        host: "github.com".into(),
    };
    assert!(
        tokens
            .get("work", &def, &ctx(&exec, &sec, &no_env))
            .is_err()
    );
    assert_eq!(exec.calls(), 0);
    tokens.reset("work");
    assert!(tokens.get("work", &def, &ctx(&exec, &sec, &no_env)).is_ok());
}

/// 偽物の ghtkn（シェルの script）: 呼ばれた引数を順に書き残し、auth では device flow の表示を出す。
fn fake_ghtkn(dir: &std::path::Path, revoke_ok: bool) -> (std::path::PathBuf, std::path::PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let log = dir.join("calls.log");
    let script = dir.join("fake-ghtkn");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\necho \"$*\" >> '{log}'\ncase \"$1\" in\n revoke) {revoke} ;;\n auth) echo 'Copy your one-time code: WXYZ-5678' >&2; echo 'This code is valid until 2026-12-01T00:15:00Z' >&2; echo 'https://github.com/login/device?skip_account_picker=true' >&2; sleep 0.3; echo 'done' >&2; exit 0 ;;\nesac\n",
            log = log.display(),
            revoke = if revoke_ok {
                "exit 0"
            } else {
                // 失敗の文にトークンの形が混じっても伏せる
                "echo 'failed to revoke ghu_LEAKEDleaked1234567890abcdef: agent is locked' >&2; exit 1"
            },
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    (script, log)
}

fn collect(rx: std::sync::mpsc::Receiver<crate::ghtkn::AuthEvent>) -> Vec<crate::ghtkn::AuthEvent> {
    let mut out = vec![];
    while let Ok(ev) = rx.recv_timeout(std::time::Duration::from_secs(10)) {
        let end = matches!(ev, crate::ghtkn::AuthEvent::Done { .. });
        out.push(ev);
        if end {
            break;
        }
    }
    out
}

#[test]
fn relogin_runs_revoke_then_auth_with_the_app_name() {
    use crate::ghtkn::{AuthEvent, start_relogin};
    let dir = tempfile::tempdir().unwrap();
    let (exe, log) = fake_ghtkn(dir.path(), true);
    let (tx, rx) = std::sync::mpsc::channel();
    start_relogin(&exe, Some("example-app"), None, tx);
    let evs = collect(rx);
    assert!(matches!(evs[0], AuthEvent::Revoked(Ok(()))), "{evs:?}");
    let code = evs.iter().find_map(|e| match e {
        AuthEvent::Code(c) => Some(c.clone()),
        _ => None,
    });
    assert_eq!(code.unwrap().code, "WXYZ-5678");
    assert!(
        matches!(evs.last(), Some(AuthEvent::Done { ok: true, .. })),
        "{evs:?}"
    );
    // 設定の App の名前で、revoke → auth の順に流した
    let calls = std::fs::read_to_string(&log).unwrap();
    assert_eq!(calls, "revoke example-app\nauth example-app\n");
}

#[test]
fn relogin_stops_when_revoke_fails_and_hides_tokens() {
    use crate::ghtkn::{AuthEvent, start_relogin};
    let dir = tempfile::tempdir().unwrap();
    let (exe, log) = fake_ghtkn(dir.path(), false);
    let (tx, rx) = std::sync::mpsc::channel();
    start_relogin(&exe, Some("example-app"), None, tx);
    let evs = collect(rx);
    assert!(matches!(evs[0], AuthEvent::Revoked(Err(_))), "{evs:?}");
    match evs.last() {
        Some(AuthEvent::Done { ok: false, message }) => {
            assert!(message.contains("ghtkn revoke が失敗しました"), "{message}");
            assert!(!message.contains("LEAKED"), "{message}");
        }
        e => panic!("{e:?}"),
    }
    // auth は流さない
    assert_eq!(
        std::fs::read_to_string(&log).unwrap(),
        "revoke example-app\n"
    );
}

/// 画像を上げる試験の応答（blobs ×n → trees → commits → refs）。
fn asset_replies(t: &Recorded, r: &Repo, n: usize, refs: Response) {
    for i in 0..n {
        t.reply(
            Method::Post,
            &r.rest("/git/blobs"),
            Response::json(201, &format!(r#"{{"sha":"b{i}"}}"#), &[]),
        );
    }
    t.reply(
        Method::Post,
        &r.rest("/git/trees"),
        Response::json(201, r#"{"sha":"t1"}"#, &[]),
    );
    t.reply(
        Method::Post,
        &r.rest("/git/commits"),
        Response::json(201, r#"{"sha":"c0ffee1234567890"}"#, &[]),
    );
    t.reply(Method::Post, &r.rest("/git/refs"), refs);
}

#[test]
fn hidden_ref_uploads_images_as_an_orphan_commit() {
    use crate::assets::{AssetFile, AssetUploader, HiddenRef};
    let r = repo();
    let t = Recorded::new();
    asset_replies(
        &t,
        &r,
        2,
        Response::json(201, r#"{"ref":"refs/ccc/assets/c0ffee1234567890"}"#, &[]),
    );
    let auth = FakeAuth::new(&[TOKEN]);
    let etags = Etags::new();
    let api = Api {
        transport: &t,
        auth: &auth,
        etags: &etags,
        now_ms: 0,
    };
    let files = vec![
        AssetFile {
            name: "1-before.png".into(),
            bytes: b"\x89PNG\r\n\x1a\nA".to_vec(),
        },
        AssetFile {
            name: "2-after_x.png".into(),
            bytes: b"\x89PNG\r\n\x1a\nB".to_vec(),
        },
    ];
    let up = HiddenRef.upload(&api, &r, &files, "msg").unwrap();
    assert_eq!(up.ref_name, "refs/ccc/assets/c0ffee1234567890");
    assert_eq!(up.commit, "c0ffee1234567890");
    assert_eq!(
        up.urls,
        vec![
            "https://github.com/example-org/example-repo/blob/c0ffee1234567890/1-before.png?raw=true",
            "https://github.com/example-org/example-repo/blob/c0ffee1234567890/2-after_x.png?raw=true",
        ]
    );
    let sent = t.sent();
    assert_eq!(sent.len(), 5);
    assert!(sent.iter().all(|s| s.authorized));
    // blob は base64 で送る
    let b0: serde_json::Value = serde_json::from_str(sent[0].body.as_deref().unwrap()).unwrap();
    assert_eq!(b0["encoding"], "base64");
    assert_eq!(b0["content"], "iVBORw0KGgpB");
    // tree は 2 つのファイル・commit は親が無い・ref は隠れた名前
    let tree: serde_json::Value = serde_json::from_str(sent[2].body.as_deref().unwrap()).unwrap();
    assert_eq!(tree["tree"][1]["path"], "2-after_x.png");
    assert_eq!(tree["tree"][1]["sha"], "b1");
    assert!(tree.get("base_tree").is_none());
    let commit: serde_json::Value = serde_json::from_str(sent[3].body.as_deref().unwrap()).unwrap();
    assert_eq!(commit["parents"], serde_json::json!([]));
    assert_eq!(commit["tree"], "t1");
    let rf: serde_json::Value = serde_json::from_str(sent[4].body.as_deref().unwrap()).unwrap();
    assert_eq!(rf["ref"], "refs/ccc/assets/c0ffee1234567890");
    // 書く要求だけ（作業のブランチ・タグには触れない）
    assert!(sent.iter().all(|s| !s.url.contains("/git/refs/heads")));
}

#[test]
fn hidden_ref_failures_are_explained() {
    use crate::assets::{AssetFile, AssetUploader, HiddenRef};
    let r = repo();
    let file = || {
        vec![AssetFile {
            name: "a.png".into(),
            bytes: b"x".to_vec(),
        }]
    };
    let auth = FakeAuth::new(&[TOKEN]);
    let etags = Etags::new();
    // 同じ中身の ref がもうある（前に上げた）: そのまま使う
    let t = Recorded::new();
    asset_replies(
        &t,
        &r,
        1,
        Response::json(422, r#"{"message":"Reference already exists"}"#, &[]),
    );
    let api = Api {
        transport: &t,
        auth: &auth,
        etags: &etags,
        now_ms: 0,
    };
    let up = HiddenRef.upload(&api, &r, &file(), "m").unwrap();
    assert_eq!(up.ref_name, "refs/ccc/assets/c0ffee1234567890");
    // refs/heads・refs/tags の外の ref を断られた: 理由を出す
    let t = Recorded::new();
    asset_replies(
        &t,
        &r,
        1,
        Response::json(422, r#"{"message":"Reference name is invalid"}"#, &[]),
    );
    let api = Api {
        transport: &t,
        auth: &auth,
        etags: &etags,
        now_ms: 0,
    };
    let e = HiddenRef.upload(&api, &r, &file(), "m").unwrap_err();
    assert!(e.contains("refs/ccc/assets/c0ffee1234567890"), "{e}");
    assert!(e.contains("Reference name is invalid"), "{e}");
    assert!(e.contains("見えるブランチ"), "{e}");
    // 権限が足りない: Contents: write が要ることを添える
    let t = Recorded::new();
    t.reply(
        Method::Post,
        &r.rest("/git/blobs"),
        Response::json(
            403,
            r#"{"message":"Resource not accessible by integration"}"#,
            &[("x-accepted-github-permissions", "contents=write")],
        ),
    );
    let api = Api {
        transport: &t,
        auth: &auth,
        etags: &etags,
        now_ms: 0,
    };
    let e = HiddenRef.upload(&api, &r, &file(), "m").unwrap_err();
    assert!(e.contains("Contents: write"), "{e}");
    assert_eq!(t.sent().len(), 1);
    // `/` を含む名前は上げない
    let t = Recorded::new();
    let api = Api {
        transport: &t,
        auth: &auth,
        etags: &etags,
        now_ms: 0,
    };
    let bad = vec![AssetFile {
        name: "../a.png".into(),
        bytes: vec![1],
    }];
    assert!(HiddenRef.upload(&api, &r, &bad, "m").is_err());
    assert!(t.sent().is_empty());
}

#[test]
fn blob_urls_follow_the_host_and_escape_names() {
    let ghes = Repo::parse_slug("ghe.example.invalid", "org/repo").unwrap();
    assert_eq!(
        crate::assets::blob_url(&ghes, "abc1234", "1-a b.png"),
        "https://ghe.example.invalid/org/repo/blob/abc1234/1-a%20b.png?raw=true"
    );
}

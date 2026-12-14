//! 人間への状態の通知（macOS の通知・Slack の Incoming Webhook）の、文の組み立てと送り出し。
//!
//! - 出来事を拾って台帳（board.db の notifications）に書くのはオーケストレーター（orchestrator/alerts.rs）
//! - 文は「[アカウントの表示名] Project の #番号「Epic の題名」が状態」。題名は TITLE_MAX 字で切る。
//!   Project の設定（notify_title_off）・アカウントのレベル S では題名を入れない。本文・相談の中身・ファイル名は入れない
//! - macOS の通知は GUI のスレッドが出す（共有の状態の `mac_alerts` に積む）
//! - Slack は専用のスレッドで送る。URL は Keychain の ccc2 の項目から読み、ログ・画面・設定ファイル・board.db に出さない。
//!   送れなくても ccc2 は止めない（記録に理由だけを残す）
//! - 返答・承認は受けない（一方向）

use ccc2_board::NotifyEvent;
use ccc2_relay::webhook::{self, PostError};
use std::sync::OnceLock;
use std::sync::mpsc::{self, Sender};
use std::time::Duration;

/// 通知の文の対象。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Subject {
    Epic {
        project: Option<String>,
        id: i64,
        /// Epic の題名（入れないときは None）
        title: Option<String>,
    },
    /// Epic の成果（Change）のマージ
    Change {
        project: Option<String>,
        id: i64,
        /// 元の Epic の番号と題名（分からないときは None。題名を入れないときは題名だけ None）
        epic: Option<(i64, Option<String>)>,
    },
    /// Main session
    Main,
    /// アカウント全体（認証切れなど）
    Account,
}

/// 名前（アカウントの表示名・Project の名前）から、改行や制御文字を除く（文の形を崩さないため）。
fn clean(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_string()
}

/// 通知に入れる Epic の題名の最大の字数（超えたら切って「…」を付ける）。
pub const TITLE_MAX: usize = 30;

/// 題名を通知に入れる形にする（制御文字を除き、TITLE_MAX 字で切る）。空なら None。
pub fn short_title(title: &str) -> Option<String> {
    let t = clean(title);
    if t.is_empty() {
        return None;
    }
    if t.chars().count() <= TITLE_MAX {
        return Some(t);
    }
    let cut: String = t.chars().take(TITLE_MAX).collect();
    Some(format!("{}…", cut.trim_end()))
}

/// 「#番号「題名」」（題名が無ければ「#番号」）。
fn numbered(id: i64, title: &Option<String>) -> String {
    match title.as_deref().and_then(short_title) {
        Some(t) => format!("#{id}「{t}」"),
        None => format!("#{id}"),
    }
}

fn epic_label(project: &Option<String>, id: i64, title: &Option<String>) -> String {
    let n = numbered(id, title);
    match project.as_deref().map(clean).filter(|p| !p.is_empty()) {
        Some(p) => format!("{p} の {n}"),
        None => n,
    }
}

fn change_label(project: &Option<String>, id: i64, epic: &Option<(i64, Option<String>)>) -> String {
    let of = match epic {
        Some((e, t)) => format!("（{}）", numbered(*e, t)),
        None => String::new(),
    };
    match project.as_deref().map(clean).filter(|p| !p.is_empty()) {
        Some(p) => format!("{p} の Change #{id}{of}"),
        None => format!("Change #{id}{of}"),
    }
}

/// 後ろに続ける語との間の空白（閉じ括弧で終わるときは空けない）。
fn spaced(label: String) -> String {
    if label.ends_with('」') || label.ends_with('）') {
        label
    } else {
        label + " "
    }
}

/// 通知の文。`account` はアカウントの表示名（無ければ ID）。
pub fn sentence(account: &str, ev: NotifyEvent, s: &Subject) -> String {
    use NotifyEvent as E;
    let what = match s {
        Subject::Epic { project, id, title } => {
            let e = spaced(epic_label(project, *id, title));
            match ev {
                E::EpicReported => format!("{e}が確認待ちで停止中"),
                E::EpicDone => format!("{e}が完了"),
                E::EpicFailed => format!("{e}が失敗"),
                E::EpicCancelled => format!("{e}が中止"),
                E::Ask => format!("{e}が人間の判断待ち（相談）"),
                E::Permission => format!("{e}が人間の判断待ち（権限の確認）"),
                E::Question => format!("{e}が人間の判断待ち（質問）"),
                E::Review => format!("{e}が人間の判断待ち（レビューの依頼）"),
                E::Conflict => format!("{e}の Change が衝突"),
                E::WorktreeKept => format!("{e}の worktree が片付けの判断待ち"),
                E::AuthExpired => format!("{e}が認証の欠落（401）で停止中（起こし直しが要る）"),
                _ => format!("{e}が{}", ev.label()),
            }
        }
        Subject::Change { project, id, epic } => {
            let b = spaced(change_label(project, *id, epic));
            match ev {
                E::BundleProposed => format!("{b}がマージの確認待ち"),
                E::BundleDone => format!("{b}のマージが完了"),
                E::BundleFailed => format!("{b}のマージが止まっている"),
                E::Conflict => format!("{b}が衝突"),
                _ => format!("{b}が{}", ev.label()),
            }
        }
        Subject::Main => match ev {
            E::AuthExpired => {
                "Main session が認証の欠落（401）で停止中（起こし直しが要る）".to_string()
            }
            _ => "Main session が人間の判断待ち（権限の確認・質問）".to_string(),
        },
        Subject::Account => match ev {
            E::AuthExpired => "認証が切れて停止中（ログインが要る）".to_string(),
            E::GithubAuth => "GitHub の認証が要ります".to_string(),
            E::GithubApproval => "PR の送信の承認待ち".to_string(),
            E::McpAuth => "MCP の同意が要ります（設定 → plugin の MCP の欄）".to_string(),
            _ => ev.label().to_string(),
        },
    };
    format!("[{}] {what}", clean(account))
}

/// macOS の通知の tag（押したときに開く画面を決める。同じ tag の通知は置き換わる）。
/// 形: `ccc2/<アカウントの ID>/<epic|change|main|account>/<番号>/<台帳の番号>`
pub fn tag(account_id: &str, s: &Subject, ledger_id: i64) -> String {
    let (kind, n) = match s {
        Subject::Epic { id, .. } => ("epic", *id),
        Subject::Change { id, .. } => ("change", *id),
        Subject::Main => ("main", 0),
        Subject::Account => ("account", 0),
    };
    format!("ccc2/{account_id}/{kind}/{n}/{ledger_id}")
}

/// tag から、開くアカウントと画面（`epic` / `change` / `main` / `account` と番号）を読む。
pub fn parse_tag(tag: &str) -> Option<(String, String, i64)> {
    let mut it = tag.split('/');
    if it.next()? != "ccc2" {
        return None;
    }
    let account = it.next()?.to_string();
    let kind = it.next()?.to_string();
    let n = it.next()?.parse().ok()?;
    Some((account, kind, n))
}

/// macOS の通知の操作（オーケストレーター → GUI）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MacAlert {
    Show { tag: String, body: String },
    Dismiss { tag: String },
}

/// Slack の Incoming Webhook に送る JSON（`text` だけ）。Slack の書式の記号（& < >）は文字として送る。
pub fn slack_payload(lines: &[String]) -> String {
    let text = lines
        .join("\n")
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    serde_json::json!({ "text": text }).to_string()
}

/// Slack に送れなかった理由（URL を含めない）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlackError {
    /// URL を保存していない
    NoUrl,
    /// Keychain を読めない
    Keychain(String),
    Post(PostError),
}

impl std::fmt::Display for SlackError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SlackError::NoUrl => write!(f, "Slack の Webhook の URL を保存していません"),
            SlackError::Keychain(e) => write!(f, "{e}"),
            SlackError::Post(e) => write!(f, "{e}"),
        }
    }
}

/// 送る先の URL として受け付けるか（設定の画面で貼るとき）。Slack の Incoming Webhook の https の URL だけ。
pub fn valid_webhook_url(url: &str) -> bool {
    let u = url.trim();
    u.starts_with("https://hooks.slack.com/")
        && u.len() > "https://hooks.slack.com/".len()
        && !u.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// 上流の証明書を確かめる CA（API の中継と同じ: macOS のルート証明書・環境変数・設定の追加の CA）。
fn roots() -> ccc2_relay::Roots {
    let mut files = ccc2_relay::system_root_files(|k| std::env::var_os(k));
    for p in crate::config::extra_ca_certs_at(&crate::config::root()) {
        if !files.contains(&p) {
            files.push(p);
        }
    }
    ccc2_relay::Roots::Files(files)
}

const TIMEOUT: Duration = Duration::from_secs(15);

/// `url` へ文を送る（呼んだスレッドで待つ）。
pub fn post_blocking(url: &str, lines: &[String]) -> Result<u16, SlackError> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| SlackError::Post(PostError::Connect))?;
    rt.block_on(webhook::post_json(
        url,
        slack_payload(lines),
        roots(),
        TIMEOUT,
    ))
    .map_err(SlackError::Post)
}

type Done = Box<dyn FnOnce(Result<u16, SlackError>) + Send>;

/// Slack へ送る（専用のスレッドで順に送り、終わったら `done` を呼ぶ）。呼んだスレッドは待たない。
pub fn send_slack(lines: Vec<String>, done: Done) {
    static TX: OnceLock<Sender<(Vec<String>, Done)>> = OnceLock::new();
    let tx = TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<(Vec<String>, Done)>();
        let _ = std::thread::Builder::new()
            .name("ccc2-slack".into())
            .spawn(move || {
                for (lines, done) in rx {
                    let r = match ccc2_secrets::Store::default().slack_webhook() {
                        Ok(Some(url)) => post_blocking(&url, &lines),
                        Ok(None) => Err(SlackError::NoUrl),
                        Err(e) => Err(SlackError::Keychain(e.to_string())),
                    };
                    done(r);
                }
            });
        tx
    });
    let _ = tx.send((lines, done));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};

    fn ep(p: &str, id: i64) -> Subject {
        Subject::Epic {
            project: Some(p.into()),
            id,
            title: None,
        }
    }

    /// 題名の付いた Epic（題名は架空）
    fn ept(p: &str, id: i64, title: &str) -> Subject {
        Subject::Epic {
            project: Some(p.into()),
            id,
            title: Some(title.into()),
        }
    }

    /// Epic の題名が番号の後に「」で付く。長い題名は切る。Change には元の Epic の番号と題名が付く（例はすべて架空）
    #[test]
    fn sentences_carry_epic_titles() {
        use NotifyEvent as E;
        assert_eq!(
            sentence(
                "Claude Max",
                E::EpicDone,
                &ept("ccc", 123, "ログの出し方を直す")
            ),
            "[Claude Max] ccc の #123「ログの出し方を直す」が完了"
        );
        assert_eq!(
            sentence("A", E::Ask, &ept("ccc", 5, "設定の画面を作る")),
            "[A] ccc の #5「設定の画面を作る」が人間の判断待ち（相談）"
        );
        // 30 字を超える題名は 30 字で切って「…」を付ける
        let long = "あ".repeat(40);
        assert_eq!(
            sentence("A", E::EpicFailed, &ept("p", 1, &long)),
            format!("[A] p の #1「{}…」が失敗", "あ".repeat(TITLE_MAX))
        );
        assert_eq!(
            short_title(&"い".repeat(TITLE_MAX)),
            Some("い".repeat(TITLE_MAX))
        );
        // 改行は文を崩さない。空の題名は付けない
        assert_eq!(
            sentence("A", E::EpicDone, &ept("p", 2, "一行目\n二行目")),
            "[A] p の #2「一行目 二行目」が完了"
        );
        assert_eq!(
            sentence("A", E::EpicDone, &ept("p", 3, " \n ")),
            "[A] p の #3 が完了"
        );
        let c = Subject::Change {
            project: Some("p".into()),
            id: 20,
            epic: Some((7, Some("ログの出し方を直す".into()))),
        };
        assert_eq!(
            sentence("A", E::BundleDone, &c),
            "[A] p の Change #20（#7「ログの出し方を直す」）のマージが完了"
        );
        // 題名を入れないとき（Project の設定・レベル S）は番号だけ
        let c = Subject::Change {
            project: Some("p".into()),
            id: 20,
            epic: Some((7, None)),
        };
        assert_eq!(
            sentence("A", E::BundleProposed, &c),
            "[A] p の Change #20（#7）がマージの確認待ち"
        );
    }

    /// 文はアカウント・Project・番号（・題名）・状態だけ
    #[test]
    fn sentences_name_account_project_number_and_state() {
        use NotifyEvent as E;
        assert_eq!(
            sentence("Claude Max", E::EpicReported, &ep("ccc", 30)),
            "[Claude Max] ccc の #30 が確認待ちで停止中"
        );
        assert_eq!(
            sentence("Claude Max", E::EpicDone, &ep("ccc", 30)),
            "[Claude Max] ccc の #30 が完了"
        );
        assert_eq!(
            sentence("会社 Claude", E::Ask, &ep("oute", 36)),
            "[会社 Claude] oute の #36 が人間の判断待ち（相談）"
        );
        assert_eq!(
            sentence("Claude Max", E::EpicFailed, &ep("ccc", 29)),
            "[Claude Max] ccc の #29 が失敗"
        );
        let b = Subject::Change {
            project: Some("xxx".into()),
            id: 3,
            epic: None,
        };
        assert_eq!(
            sentence("LLM 基盤", E::BundleProposed, &b),
            "[LLM 基盤] xxx の Change #3 がマージの確認待ち"
        );
        assert_eq!(
            sentence("LLM 基盤", E::BundleFailed, &b),
            "[LLM 基盤] xxx の Change #3 のマージが止まっている"
        );
        assert_eq!(
            sentence("LLM 基盤", E::BundleDone, &b),
            "[LLM 基盤] xxx の Change #3 のマージが完了"
        );
        assert_eq!(
            sentence("max_plan", E::MainBlocked, &Subject::Main),
            "[max_plan] Main session が人間の判断待ち（権限の確認・質問）"
        );
        assert_eq!(
            sentence(
                "x",
                E::Permission,
                &Subject::Epic {
                    project: None,
                    id: 4,
                    title: None,
                }
            ),
            "[x] #4 が人間の判断待ち（権限の確認）"
        );
        // どの出来事・対象でも、文はアカウントの表示名で始まる
        for e in NotifyEvent::ALL {
            for s in [ep("p", 1), b.clone(), Subject::Main, Subject::Account] {
                assert!(sentence("Claude Max", *e, &s).starts_with("[Claude Max] "));
            }
        }
        // 名前の改行は文を崩さない
        assert_eq!(
            sentence("a\nb", E::EpicDone, &ep("p\r\nq", 1)),
            "[a b] p  q の #1 が完了"
        );
    }

    #[test]
    fn tags_round_trip() {
        let t = tag("max_plan", &ep("ccc", 30), 7);
        assert_eq!(t, "ccc2/max_plan/epic/30/7");
        assert_eq!(parse_tag(&t), Some(("max_plan".into(), "epic".into(), 30)));
        assert_eq!(parse_tag("other/x/epic/1/2"), None);
    }

    #[test]
    fn slack_payload_is_plain_text_json() {
        let p = slack_payload(&["[A] a<b>&c の #1 が完了".into(), "[A] x".into()]);
        let v: serde_json::Value = serde_json::from_str(&p).unwrap();
        assert_eq!(v["text"], "[A] a&lt;b&gt;&amp;c の #1 が完了\n[A] x");
        assert_eq!(v.as_object().unwrap().len(), 1);
    }

    #[test]
    fn only_slack_webhook_urls_are_accepted() {
        assert!(valid_webhook_url("https://hooks.slack.com/services/T/B/x"));
        assert!(!valid_webhook_url("http://hooks.slack.com/services/T/B/x"));
        assert!(!valid_webhook_url("https://example.com/hooks.slack.com/"));
        assert!(!valid_webhook_url("https://hooks.slack.com/"));
        assert!(!valid_webhook_url("https://hooks.slack.com/a b"));
    }

    /// 127.0.0.1 の偽のサーバーへ送る（本物の Slack には送らない）
    #[test]
    fn posts_to_a_fake_server() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/services/T/B/secret", l.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut head = String::new();
            let mut len = 0;
            loop {
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
                if line == "\r\n" {
                    break;
                }
                head.push_str(&line);
            }
            let mut body = vec![0; len];
            r.read_exact(&mut body).unwrap();
            s.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok")
                .unwrap();
            (head, String::from_utf8(body).unwrap())
        });
        let code = post_blocking(&url, &["[Claude Max] ccc の #30 が完了".into()]).unwrap();
        assert_eq!(code, 200);
        let (head, body) = server.join().unwrap();
        assert!(
            head.starts_with("POST /services/T/B/secret HTTP/1.1"),
            "{head}"
        );
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["text"], "[Claude Max] ccc の #30 が完了");
    }
}

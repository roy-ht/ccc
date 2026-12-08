//! 会話の検索の試験（会話はすべて架空のもの）。

use super::*;
use crate::chat::ChatStore;

const DAY: i64 = 86_400_000;
/// 試験の「今」（2026-12-08 00:00 UTC）
const NOW: i64 = 1_796_688_000_000;

/// 試験用の chat.db を作り、行を足す窓口を返す。
struct Fixture {
    _dir: tempfile::TempDir,
    path: std::path::PathBuf,
    conn: Connection,
    n: i64,
}

impl Fixture {
    fn new() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chat.db");
        drop(ChatStore::open(&path).unwrap());
        let conn = Connection::open(&path).unwrap();
        Fixture {
            _dir: dir,
            path,
            conn,
            n: 0,
        }
    }

    fn add(&mut self, agent: &str, role: &str, text: &str, at: i64, topic: &str) -> i64 {
        self.n += 1;
        self.conn
            .execute(
                "INSERT INTO chat_messages (agent, role, text, created_at, uuid, topic) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![agent, role, text, at, format!("u{}", self.n), topic],
            )
            .unwrap();
        self.conn.last_insert_rowid()
    }

    fn main(&mut self, role: &str, text: &str, at: i64) -> i64 {
        self.add("main", role, text, at, "")
    }

    fn reader(&self) -> ChatReader {
        ChatReader::open(&self.path).unwrap().unwrap()
    }
}

fn no_epics(_: i64) -> Option<String> {
    None
}

fn q(words: &[&str]) -> SearchQuery {
    SearchQuery {
        words: words.iter().map(|w| w.to_string()).collect(),
        ..Default::default()
    }
}

fn ids(r: &(Vec<Hit>, Option<i64>)) -> Vec<i64> {
    r.0.iter().map(|h| h.id).collect()
}

#[test]
fn words_are_and_and_match_japanese_parts_and_short_words() {
    let mut f = Fixture::new();
    let a = f.main("human", "架空の請求画面の色を青にしたい", NOW - 3 * DAY);
    let b = f.main("assistant", "請求画面の色は Epic で直します", NOW - 2 * DAY);
    let _c = f.main("human", "ログイン画面の文字を大きく", NOW - DAY);
    let r = f.reader();
    // 日本語の部分一致（分かち書きに関わらない）、新しい順
    assert_eq!(
        ids(&r.search(&q(&["請求画面"]), &no_epics).unwrap()),
        vec![b, a]
    );
    // AND
    assert_eq!(
        ids(&r.search(&q(&["請求", "青"]), &no_epics).unwrap()),
        vec![a]
    );
    // 1 文字の語・英字の大文字小文字
    assert_eq!(
        ids(&r.search(&q(&["色", "epic"]), &no_epics).unwrap()),
        vec![b]
    );
    // LIKE の特別な文字はそのままの文字として探す
    assert!(r.search(&q(&["%"]), &no_epics).unwrap().0.is_empty());
    let hit = &r.search(&q(&["青"]), &no_epics).unwrap().0[0];
    assert_eq!(hit.speaker, Speaker::Human);
    assert_eq!(hit.created_at, NOW - 3 * DAY);
    assert!(hit.excerpt.contains("青にしたい"), "{}", hit.excerpt);
}

#[test]
fn period_speaker_order_and_cursor() {
    let mut f = Fixture::new();
    let old = f.main("human", "予定表の件", NOW - 30 * DAY);
    let mid = f.main("assistant", "予定表を作ります", NOW - 5 * DAY);
    let notice = f.main("ccc", "[ccc] Epic #9 の予定表が完了", NOW - 2 * DAY);
    let new = f.main("human", "予定表を見た", NOW - DAY);
    let tool = f.main("tool", "mcp__ccc2__epic_get", NOW - DAY + 1);
    let r = f.reader();
    let recent = SearchQuery {
        since: parse_when("7d", NOW, false),
        ..q(&["予定表"])
    };
    assert_eq!(
        ids(&r.search(&recent, &no_epics).unwrap()),
        vec![new, notice, mid]
    );
    let older = SearchQuery {
        until: parse_when("7d", NOW, false),
        ..q(&["予定表"])
    };
    assert_eq!(ids(&r.search(&older, &no_epics).unwrap()), vec![old]);
    let humans = SearchQuery {
        speakers: vec![Speaker::Human],
        oldest_first: true,
        ..q(&["予定表"])
    };
    assert_eq!(ids(&r.search(&humans, &no_epics).unwrap()), vec![old, new]);
    // 道具は既定では探さない
    assert!(r.search(&q(&["epic_get"]), &no_epics).unwrap().0.is_empty());
    let tools = SearchQuery {
        speakers: vec![Speaker::Tool],
        ..q(&["epic_get"])
    };
    assert_eq!(ids(&r.search(&tools, &no_epics).unwrap()), vec![tool]);
    // 上限と続き
    let first = r
        .search(
            &SearchQuery {
                limit: 2,
                ..q(&["予定表"])
            },
            &no_epics,
        )
        .unwrap();
    assert_eq!(ids(&first), vec![new, notice]);
    assert_eq!(first.1, Some(notice));
    let second = r
        .search(
            &SearchQuery {
                limit: 2,
                cursor: first.1,
                ..q(&["予定表"])
            },
            &no_epics,
        )
        .unwrap();
    assert_eq!(ids(&second), vec![mid, old]);
    assert_eq!(second.1, None);
}

#[test]
fn project_filter_uses_the_conversation_tags_and_keepalive_is_skipped() {
    let mut f = Fixture::new();
    let tagged = f.main("human", "[Project: shop] 在庫の表示を直して", NOW - 4 * DAY);
    let reply = f.main(
        "assistant",
        "在庫の表示の Epic を作ります",
        NOW - 4 * DAY + 1,
    );
    // 札の無いターンは、知らせの Epic の Project
    let notice = f.main(
        "ccc",
        "[ccc] Epic #12 在庫の集計が完了しました",
        NOW - 3 * DAY,
    );
    let other = f.main(
        "human",
        "[Project: blog] 在庫という言葉の記事",
        NOW - 2 * DAY,
    );
    f.main("ccc", "[ccc] keepalive", NOW - DAY);
    let r = f.reader();
    let epic = |n: i64| (n == 12).then(|| "shop".to_string());
    let shop = SearchQuery {
        project: Some("shop".into()),
        ..q(&["在庫"])
    };
    assert_eq!(
        ids(&r.search(&shop, &epic).unwrap()),
        vec![notice, reply, tagged]
    );
    let all = r.search(&q(&["在庫"]), &epic).unwrap();
    assert_eq!(ids(&all), vec![other, notice, reply, tagged]);
    // 札は抜粋から外し、Project として返す
    let h = &all.0[0];
    assert_eq!(h.topic.as_ref().unwrap().project.as_deref(), Some("blog"));
    assert!(!h.excerpt.contains("[Project:"), "{}", h.excerpt);
    assert!(r.search(&q(&["keepalive"]), &epic).unwrap().0.is_empty());
}

#[test]
fn reminders_are_not_searched_and_excerpts_are_short() {
    let mut f = Fixture::new();
    let long = format!("{}目印{}", "あ".repeat(500), "い".repeat(500));
    let id = f.main("human", &long, NOW);
    f.main(
        "human",
        "本文\n<system-reminder>\n補足の中の秘密の語\n</system-reminder>",
        NOW,
    );
    let r = f.reader();
    assert!(r.search(&q(&["秘密の語"]), &no_epics).unwrap().0.is_empty());
    let h = &r.search(&q(&["目印"]), &no_epics).unwrap().0;
    assert_eq!(h[0].id, id);
    let n = h[0].excerpt.chars().count();
    assert!(n <= EXCERPT_BEFORE + EXCERPT_AFTER + 4, "{n}");
    assert!(h[0].excerpt.starts_with('…') && h[0].excerpt.ends_with('…'));
}

#[test]
fn read_returns_full_text_and_neighbours_of_main_only() {
    let mut f = Fixture::new();
    let a = f.main("human", "最初の話", NOW - 10);
    f.main("tool", "mcp__ccc2__board_overview", NOW - 9);
    let b = f.main("assistant", "返事", NOW - 8);
    let long = "長".repeat(FULL_TEXT_MAX + 10);
    let t = f.main("human", &long, NOW - 7);
    f.main("ccc", "[ccc] keepalive", NOW - 6);
    let c = f.main("assistant", "次の返事", NOW - 5);
    let epic_row = f.add("epic-3", "human", "Epic Agent の会話", NOW - 4, "");
    let r = f.reader();
    let th = r.read(t, 3, &Speaker::DEFAULT, &no_epics).unwrap().unwrap();
    assert_eq!(th.target.id, t);
    assert!(th.target.cut);
    assert_eq!(th.target.text.chars().count(), FULL_TEXT_MAX);
    assert_eq!(
        th.before.iter().map(|s| s.id).collect::<Vec<_>>(),
        vec![a, b]
    );
    assert_eq!(th.after.iter().map(|s| s.id).collect::<Vec<_>>(), vec![c]);
    // Main 以外の会話の id は読めない
    assert!(
        r.read(epic_row, 3, &Speaker::DEFAULT, &no_epics)
            .unwrap()
            .is_none()
    );
    assert!(
        r.search(&q(&["Epic Agent の会話"]), &no_epics)
            .unwrap()
            .0
            .is_empty()
    );
}

#[test]
fn reading_does_not_write_or_create() {
    let f = Fixture::new();
    let dir = f.path.parent().unwrap().to_path_buf();
    assert!(ChatReader::open(&dir.join("none.db")).unwrap().is_none());
    assert!(!dir.join("none.db").exists());
    let r = f.reader();
    let err = r
        .conn
        .execute("DELETE FROM chat_messages", [])
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("readonly") || err.contains("read-only") || err.contains("query_only"),
        "{err}"
    );
}

#[test]
fn when_formats() {
    let now = NOW;
    assert_eq!(parse_when("7d", now, false), Some(now - 7 * DAY));
    assert_eq!(parse_when("直近3日", now, false), Some(now - 3 * DAY));
    assert_eq!(parse_when("24h", now, false), Some(now - DAY));
    assert_eq!(parse_when("2w", now, false), Some(now - 14 * DAY));
    assert_eq!(parse_when("2026-12-08T00:00:00Z", now, false), Some(NOW));
    let start = parse_when("2026-12-01", now, false).unwrap();
    let end = parse_when("2026-12-01", now, true).unwrap();
    assert_eq!(end - start, DAY);
    assert_eq!(format_local(start), "2026-12-01 00:00");
    let t = parse_when("2026-12-01 09:30", now, false).unwrap();
    assert_eq!(t - start, (9 * 60 + 30) * 60_000);
    assert_eq!(
        parse_when("2026-12-01T09:30:15", now, true),
        Some(t + 15_000)
    );
    assert_eq!(parse_when("きのう", now, false), None);
    assert_eq!(parse_when("2026-13-01", now, false), None);
}

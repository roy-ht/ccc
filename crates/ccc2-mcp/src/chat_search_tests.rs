//! chat_search の道具の試験（会話はすべて架空のもの）。
//! 2 つのアカウントのディレクトリを作り、自分のアカウントの chat.db だけを読むこと・書かないことを確かめる。

use crate::{Role, Server};
use ccc2_board::Board;
use ccc2_board::chat::ChatStore;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const HOUR: i64 = 3_600_000;

/// アカウントのディレクトリ（board.db と chat.db）を作り、会話を足す。足した行の id を返す。
fn account(dir: &Path, rows: &[(&str, &str, i64)]) -> Vec<i64> {
    std::fs::create_dir_all(dir).unwrap();
    drop(Board::open(&dir.join("board.db")).unwrap());
    let chat = dir.join("chat.db");
    drop(ChatStore::open(&chat).unwrap());
    let conn = rusqlite::Connection::open(&chat).unwrap();
    rows.iter()
        .enumerate()
        .map(|(i, (role, text, ago))| {
            conn.execute(
                "INSERT INTO chat_messages (agent, role, text, created_at, uuid) VALUES ('main', ?1, ?2, ?3, ?4)",
                rusqlite::params![role, text, ccc2_board::now_ms() - ago, format!("{}-{i}", dir.display())],
            )
            .unwrap();
            conn.last_insert_rowid()
        })
        .collect()
}

fn server(dir: &Path, role: Role) -> Server {
    let db = dir.join("board.db");
    Server {
        board: Board::open(&db).unwrap(),
        role,
        peers: None,
        root: None,
        seen: Default::default(),
        chat_db: Server::chat_db_for(&db),
    }
}

fn call(s: &Server, args: Value) -> (bool, String) {
    let r = s
        .handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "chat_search", "arguments": args}}))
        .unwrap();
    let res = &r["result"];
    (
        res["isError"].as_bool().unwrap_or(false),
        res["content"][0]["text"].as_str().unwrap_or("").to_string(),
    )
}

/// ディレクトリの中のファイルの名前と中身（書き込んでいないことを確かめる）。
fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut v: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_file())
        .map(|p| (p.clone(), std::fs::read(&p).unwrap()))
        .collect();
    v.sort();
    v
}

#[test]
fn searches_only_own_account_and_reads_by_id() {
    let root = tempfile::tempdir().unwrap();
    let mine = root.path().join("accounts/a");
    let other = root.path().join("accounts/b");
    let my_ids = account(
        &mine,
        &[
            (
                "human",
                "[Project: shop] 架空の割引の表示を直して",
                5 * HOUR,
            ),
            (
                "assistant",
                "割引の表示を直す Epic を作ります",
                5 * HOUR - 1,
            ),
            ("human", "ありがとう", 4 * HOUR),
        ],
    );
    // ほかのアカウントの会話（id が重ならないよう多めに入れる）
    let other_rows: Vec<(&str, &str, i64)> = (0..10)
        .map(|_| ("human", "別のアカウントの割引の秘密の話", HOUR))
        .collect();
    let other_ids = account(&other, &other_rows);
    let s = server(&mine, Role::Main);

    let (err, text) = call(&s, json!({"query": "割引 表示"}));
    assert!(!err, "{text}");
    assert!(text.contains(&format!("#{}", my_ids[1])), "{text}");
    assert!(text.contains(&format!("#{}", my_ids[0])), "{text}");
    assert!(text.contains("人間 [shop]"), "{text}");
    assert!(text.contains("Main [shop]"), "{text}");
    assert!(
        !text.contains("秘密"),
        "ほかのアカウントの会話は出ない: {text}"
    );
    // 新しい順
    let p1 = text.find(&format!("#{} ", my_ids[1])).unwrap();
    let p0 = text.find(&format!("#{} ", my_ids[0])).unwrap();
    assert!(p1 < p0, "{text}");

    let (_, text) = call(&s, json!({"query": "秘密"}));
    assert!(text.contains("見つかりませんでした"), "{text}");
    // ほかのアカウントにしか無い id は読めない
    let (err, text) = call(&s, json!({"id": other_ids[9]}));
    assert!(err && text.contains("ありません"), "{text}");

    // id で全文と前後
    let (err, text) = call(&s, json!({"id": my_ids[1], "context": 1}));
    assert!(!err, "{text}");
    assert!(text.contains(&format!("▶ #{}", my_ids[1])), "{text}");
    assert!(text.contains("割引の表示を直す Epic を作ります"), "{text}");
    assert!(
        text.contains(&format!("#{}", my_ids[0])) && text.contains(&format!("#{}", my_ids[2])),
        "{text}"
    );

    // 期間・話し手・Project・上限と続き
    let (_, text) = call(&s, json!({"query": "割引", "since": "1h"}));
    assert!(text.contains("見つかりませんでした"), "{text}");
    let (_, text) = call(&s, json!({"query": "割引", "speakers": ["main"]}));
    assert!(!text.contains(&format!("#{} ", my_ids[0])), "{text}");
    let (_, text) = call(&s, json!({"query": "割引", "project": "blog"}));
    assert!(text.contains("見つかりませんでした"), "{text}");
    let (_, text) = call(&s, json!({"query": "割引", "limit": 1}));
    assert!(
        text.contains(&format!("next: cursor={}", my_ids[1])),
        "{text}"
    );
    let (_, text) = call(
        &s,
        json!({"query": "割引", "limit": 1, "cursor": my_ids[1]}),
    );
    assert!(
        text.contains(&format!("#{} ", my_ids[0])) && !text.contains("next:"),
        "{text}"
    );
    let (err, text) = call(&s, json!({"query": "割引", "since": "きのう"}));
    assert!(err && text.contains("since"), "{text}");
    let (err, _) = call(&s, json!({}));
    assert!(err);
}

#[test]
fn does_not_write_the_conversation_record() {
    let root = tempfile::tempdir().unwrap();
    let mine = root.path().join("a");
    let ids = account(&mine, &[("human", "架空の話題", HOUR)]);
    let s = server(&mine, Role::Main);
    // 記録を書く側（ccc2 本体）が開いていない状態を作る（-wal・-shm が片付いた状態）
    let before = snapshot(&mine);
    let (err, text) = call(&s, json!({"query": "話題"}));
    assert!(!err && text.contains("架空の話題"), "{text}");
    call(&s, json!({"id": ids[0]}));
    let chat = |v: &[(PathBuf, Vec<u8>)]| {
        v.iter()
            .filter(|(p, _)| p.file_name().unwrap() == "chat.db")
            .cloned()
            .collect::<Vec<_>>()
    };
    assert_eq!(chat(&snapshot(&mine)), chat(&before));
    // chat.db が無ければ作らない
    let empty = root.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let s = Server {
        chat_db: Server::chat_db_for(&empty.join("board.db")),
        ..server(&mine, Role::Main)
    };
    let (err, text) = call(&s, json!({"query": "話題"}));
    assert!(!err && text.contains("まだありません"), "{text}");
    assert!(!empty.join("chat.db").exists());
}

#[test]
fn only_main_has_the_tool_and_output_is_bounded() {
    let root = tempfile::tempdir().unwrap();
    let mine = root.path().join("a");
    let long = format!("{}架空の目印{}", "前".repeat(300), "後".repeat(300));
    let rows: Vec<(&str, &str, i64)> = (0..40)
        .map(|i| ("human", long.as_str(), i * 1000 + 1))
        .collect();
    account(&mine, &rows);
    let names = |s: &Server| -> Vec<String> {
        s.handle(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}))
            .unwrap()["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect()
    };
    let main = server(&mine, Role::Main);
    assert!(names(&main).contains(&"chat_search".to_string()));
    let worker = server(&mine, Role::Worker { epic_id: 1 });
    assert!(!names(&worker).contains(&"chat_search".to_string()));
    let (err, _) = call(&worker, json!({"query": "目印"}));
    assert!(err, "Epic Agent は使えない");

    let (err, text) = call(&main, json!({"query": "目印", "limit": 100}));
    assert!(!err);
    assert!(
        text.chars().count() <= super::chat_search::OUTPUT_MAX + 100,
        "{}",
        text.chars().count()
    );
    assert!(text.contains("next: cursor="), "{text}");
    assert!(text.lines().filter(|l| l.starts_with('#')).count() <= 30);
}

//! 道具の返す文を丸ごと固定するテストの仕組み（golden テスト）。
//!
//! tests.rs の `call` を通った呼び出しごとに「道具の名前・引数・返した文」と、その呼び出しで
//! 増えたメッセージ・送信待ちを 1 つの記録にし、`src/golden/<テスト名>.txt` の同じ順番の記録と比べる。
//! 返す文やエージェントへ届く文を変えずにコードを組み替えるための確かめに使う。
//!
//! 記録を作り直すときは `CCC2_UPDATE_GOLDEN=1 cargo test -p ccc2-mcp` で実行し、差分を目で確かめてからコミットする。
//! 時刻（`HH:MM`・`YYYY-MM-DD`）と一時ディレクトリの場所は実行のたびに変わるので伏せて比べる。

use crate::tools::Role;
use ccc2_board::Board;
use serde_json::Value;
use std::cell::RefCell;
use std::path::PathBuf;

/// 記録と記録の区切り。
const SEP: &str = "\n=====\n";

#[derive(Default)]
struct State {
    /// 何番目の呼び出しか
    n: usize,
    /// これまでに記録したメッセージ・送信待ちの最大の id
    last_message: i64,
    last_outbox: i64,
    /// 作り直すときに書き出す記録
    written: Vec<String>,
    /// 比べる相手（ファイルから読んだもの）
    expected: Option<Vec<String>>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

fn test_name() -> String {
    // libtest はテストごとにテスト名を付けたスレッドで動かす（例: `tests::foo`）
    std::thread::current()
        .name()
        .unwrap_or("unknown")
        .trim_start_matches("tests::")
        .to_string()
}

fn path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("src/golden")
        .join(format!("{}.txt", test_name()))
}

fn updating() -> bool {
    std::env::var("CCC2_UPDATE_GOLDEN").is_ok_and(|v| v == "1")
}

/// 時刻の表示を伏せる（`17:05` → `HH:MM`、`2026-11-12` → `YYYY-MM-DD`）。
pub(crate) fn mask(s: &str) -> String {
    let c: Vec<char> = s.chars().collect();
    let d = |i: usize| c.get(i).is_some_and(|x| x.is_ascii_digit());
    let mut out = String::new();
    let mut i = 0;
    while i < c.len() {
        let boundary = i == 0 || !c[i - 1].is_ascii_digit();
        if boundary
            && d(i)
            && d(i + 1)
            && d(i + 2)
            && d(i + 3)
            && c.get(i + 4) == Some(&'-')
            && d(i + 5)
            && d(i + 6)
            && c.get(i + 7) == Some(&'-')
            && d(i + 8)
            && d(i + 9)
        {
            out.push_str("YYYY-MM-DD");
            i += 10;
        } else if boundary
            && d(i)
            && d(i + 1)
            && c.get(i + 2) == Some(&':')
            && d(i + 3)
            && d(i + 4)
            && !d(i + 5)
        {
            out.push_str("HH:MM");
            i += 5;
        } else {
            out.push(c[i]);
            i += 1;
        }
    }
    out
}

fn record(board: &Board, role: &Role, name: &str, args: &Value, out: &(bool, String)) -> String {
    let role = match role {
        Role::Main => "main".to_string(),
        Role::Worker { epic_id } => format!("worker#{epic_id}"),
    };
    let mut r = format!(
        "[{role}] {name} {}\n--> {}\n{}",
        sorted(args),
        if out.0 { "error" } else { "ok" },
        out.1
    );
    STATE.with(|st| {
        let mut st = st.borrow_mut();
        let mut msgs = board.recent_messages(10_000).unwrap_or_default();
        msgs.reverse();
        for m in msgs.iter().filter(|m| m.id > st.last_message) {
            r.push_str(&format!(
                "\n--- message epic={:?} kind={:?} author={} ref={:?} notify={}\n{}",
                m.epic_id, m.kind, m.author, m.reference, m.notify_main, m.body
            ));
        }
        if let Some(m) = msgs.last() {
            st.last_message = st.last_message.max(m.id);
        }
        let outbox = board.pending_outbox().unwrap_or_default();
        for o in outbox.iter().filter(|o| o.id > st.last_outbox) {
            r.push_str(&format!("\n--- outbox to={}\n{}", o.target, o.text));
        }
        if let Some(o) = outbox.last() {
            st.last_outbox = st.last_outbox.max(o.id);
        }
    });
    mask(&mask_tmp(&r))
}

/// キーを名前の順に並べた JSON。ワークスペース全体でビルドすると serde_json の
/// `preserve_order` が効いて書いた順になるため、どちらでも同じ文にする。
fn sorted(v: &Value) -> String {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<_> = m.keys().collect();
            keys.sort();
            let items: Vec<String> = keys
                .into_iter()
                .map(|k| format!("{}:{}", Value::String(k.clone()), sorted(&m[k])))
                .collect();
            format!("{{{}}}", items.join(","))
        }
        Value::Array(a) => format!("[{}]", a.iter().map(sorted).collect::<Vec<_>>().join(",")),
        _ => v.to_string(),
    }
}

/// 一時ディレクトリの場所（実行のたびに変わる）を `$TMP/.tmpXXXXXX` に伏せる。
fn mask_tmp(s: &str) -> String {
    let mut s = s.to_string();
    let tmp = std::env::temp_dir();
    let mut roots = vec![tmp.display().to_string()];
    if let Ok(c) = tmp.canonicalize() {
        roots.push(c.display().to_string());
    }
    for root in roots {
        let root = root.trim_end_matches('/').to_string() + "/";
        s = s.replace(&root, "$TMP/");
    }
    // tempfile の名前（`.tmp` + 英数字 6 文字）
    let mut out = String::new();
    let mut rest = s.as_str();
    while let Some(i) = rest.find("$TMP/.tmp") {
        let (head, tail) = rest.split_at(i + "$TMP/.tmp".len());
        out.push_str(head);
        let n = tail
            .chars()
            .take(6)
            .take_while(|c| c.is_ascii_alphanumeric())
            .count();
        out.push_str("XXXXXX");
        rest = &tail[n..];
    }
    out.push_str(rest);
    out
}

/// 1 回の呼び出しを記録と比べる（作り直すときは書き出す）。
pub(crate) fn check(board: &Board, role: &Role, name: &str, args: &Value, out: &(bool, String)) {
    let rec = record(board, role, name, args, out);
    STATE.with(|st| {
        let mut st = st.borrow_mut();
        let n = st.n;
        st.n += 1;
        if updating() {
            st.written.push(rec);
            let p = path();
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, st.written.join(SEP) + "\n").unwrap();
            return;
        }
        if st.expected.is_none() {
            let p = path();
            let text = std::fs::read_to_string(&p).unwrap_or_else(|_| {
                panic!(
                    "{} がありません。CCC2_UPDATE_GOLDEN=1 で作ってください",
                    p.display()
                )
            });
            let text = text.strip_suffix('\n').unwrap_or(&text);
            st.expected = Some(text.split(SEP).map(str::to_string).collect());
        }
        let want = st.expected.as_ref().unwrap().get(n).cloned();
        assert_eq!(
            want.as_deref(),
            Some(rec.as_str()),
            "{} 番目の呼び出し（{}）が記録と違います",
            n + 1,
            path().display()
        );
    });
}

#[test]
fn mask_hides_dates_and_times() {
    assert_eq!(
        mask("2026-11-12 17:05 と 3:4・123:45・12:345"),
        "YYYY-MM-DD HH:MM と 3:4・123:45・12:345"
    );
}

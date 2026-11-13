//! Main session の記憶（specs/ccc2/memory.md）。
//!
//! Main session は起動し直すたびに新しい会話で始まる（`--resume` しない）。続きができるよう、
//! 次の 2 つを残し、起動のときに渡す。
//!
//! - **決まりごと**（rule）: 長く守る約束。2 つの場所に分ける
//!   - アカウント共通（`~/.ccc2/rules.db`）: 全アカウントの Main が読む。**人間が画面で編集するだけ**
//!     （Main から書けると、上のレベルのアカウントで知った内容が下のレベルへ漏れる経路になるため）
//!   - アカウントごと（`board.db` の `rules`）: そのアカウントの Main だけが読む。
//!     人間が画面で編集するほか、人間が承諾・指示したときだけ Main が MCP で書く
//! - **短期の記憶**（memo）: アカウントごと（`board.db` の `memos`）。Main が自分で書き、終わったら自分で消す

use crate::db::query_list;
use crate::{Error, Result, now_ms};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::{Path, PathBuf};

/// 決まりごとの件数の上限（場所ごと）。
pub const MAX_RULES: usize = 100;
/// 短期の記憶の件数の上限。
pub const MAX_MEMOS: usize = 50;
/// 1 件の文字数の上限。
pub const MAX_ITEM_CHARS: usize = 2000;

/// 決まりごとの場所。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleScope {
    /// アカウント共通（全アカウントの Main が読む）
    Common,
    /// このアカウントだけ
    Account,
}

impl RuleScope {
    pub fn label(self) -> &'static str {
        match self {
            RuleScope::Common => "アカウント共通",
            RuleScope::Account => "このアカウント",
        }
    }
}

/// 決まりごと・短期の記憶の 1 件。
#[derive(Debug, Clone, PartialEq)]
pub struct MemoryItem {
    pub id: i64,
    pub text: String,
    pub created_at: i64,
    pub updated_at: i64,
}

/// アカウント共通の決まりごとの最初の内容。もとは Main session への指示（MAIN_PROMPT・MCP の instructions）に
/// 書いていた、人間の好みに当たるもの。rules.db を初めて作るときに入れる（消しても入れ直さない）。
pub const DEFAULT_COMMON_RULES: &[&str] = &[
    "Epic は細かく分けすぎない。1 つの会話で複数の依頼が来ても、同じ Project の内容なら基本 1 つの Epic にまとめ、依頼ごとの項目を goal と criteria に並べる（例: 「A の修正・B の追加・C の文書化」で 1 Epic）。Epic の中をどう分けるかは Epic Agent が Task で決める。",
    "Epic を分けるのは、Project が違うとき・人間が分けるよう言ったとき・独立に並行して進める理由がはっきりしているとき（別々に PR にしたい、待ち時間の長い作業を切り離したい など）だけにする。",
    "作業中の Epic に関係する依頼なら、新しく作らず epic_instruct で指示し、criterion_add で完了条件を足す。",
    "人間には日本語で、短く要点から話す。",
];

/// 共通の決まりごとの DB の作り。版 1 を基準に固定し、それより後の変更は `steps` に足す（migrate.rs の決まり）。
pub(crate) const COMMON_LAYOUT: crate::migrate::Layout = crate::migrate::Layout {
    name: "アカウント共通の決まりごと",
    base_version: 1,
    base: COMMON_BASE,
    steps: &[],
};

/// 版 1 の表（**書き換えない**）。
const COMMON_BASE: &str = "
CREATE TABLE rules (
    id          INTEGER PRIMARY KEY,
    text        TEXT NOT NULL,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);
CREATE TABLE meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
";

/// Main session が自分で決まりごとを変えた後の指紋（board.db の meta のキー）。
/// ccc2 はこれと同じ指紋への変化を、起動中の Main への知らせの対象から外す。
pub const RULES_ACK_KEY: &str = "rules.ack";

/// 最初の内容を入れたかの印（meta のキー）。
const SEEDED: &str = "seeded";

pub fn common_rules_path(root: &Path) -> PathBuf {
    root.join("rules.db")
}

/// アカウント共通の決まりごと（`~/.ccc2/rules.db`）。書くのは ccc2 の画面だけ。
pub struct CommonRules {
    conn: Connection,
}

impl CommonRules {
    /// 開く（無ければ作り、最初の内容を入れる）。ccc2 のアプリだけが使う。
    pub fn open(path: &Path) -> Result<CommonRules> {
        crate::db::open_file(path, None, Self::init)
    }

    pub fn open_in_memory() -> Result<CommonRules> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<CommonRules> {
        crate::db::use_wal(&conn)?;
        COMMON_LAYOUT.apply(&conn)?;
        let tx =
            rusqlite::Transaction::new_unchecked(&conn, rusqlite::TransactionBehavior::Immediate)?;
        let seeded: Option<String> = tx
            .query_row("SELECT value FROM meta WHERE key = ?1", [SEEDED], |r| {
                r.get(0)
            })
            .optional()?;
        if seeded.is_none() {
            let now = now_ms();
            for t in DEFAULT_COMMON_RULES {
                tx.execute(
                    "INSERT INTO rules (text, created_at, updated_at) VALUES (?1, ?2, ?2)",
                    params![t, now],
                )?;
            }
            tx.execute("INSERT INTO meta (key, value) VALUES (?1, '1')", [SEEDED])?;
        }
        tx.commit()?;
        Ok(CommonRules { conn })
    }

    /// 読むだけ（MCP サーバー・起動の組み立て）。ファイルが無ければ空。
    pub fn read(path: &Path) -> Result<Vec<MemoryItem>> {
        if !path.exists() {
            return Ok(vec![]);
        }
        let conn = Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(crate::db::BUSY_TIMEOUT)?;
        let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if v < COMMON_LAYOUT.base_version {
            return Ok(vec![]);
        }
        list(&conn, "rules")
    }

    pub fn list(&self) -> Result<Vec<MemoryItem>> {
        list(&self.conn, "rules")
    }
    pub fn add(&self, text: &str) -> Result<MemoryItem> {
        add(&self.conn, "rules", text, MAX_RULES)
    }
    pub fn edit(&self, id: i64, text: &str) -> Result<MemoryItem> {
        edit(&self.conn, "rules", id, text)
    }
    pub fn remove(&self, id: i64) -> Result<()> {
        remove(&self.conn, "rules", id)
    }
}

impl crate::Board {
    /// このアカウントの決まりごと（古い順）。
    pub fn list_rules(&self) -> Result<Vec<MemoryItem>> {
        list(&self.conn, "rules")
    }
    pub fn add_rule(&self, text: &str) -> Result<MemoryItem> {
        add(&self.conn, "rules", text, MAX_RULES)
    }
    pub fn edit_rule(&self, id: i64, text: &str) -> Result<MemoryItem> {
        edit(&self.conn, "rules", id, text)
    }
    pub fn remove_rule(&self, id: i64) -> Result<()> {
        remove(&self.conn, "rules", id)
    }
    /// 短期の記憶（古い順）。
    pub fn list_memos(&self) -> Result<Vec<MemoryItem>> {
        list(&self.conn, "memos")
    }
    pub fn add_memo(&self, text: &str) -> Result<MemoryItem> {
        add(&self.conn, "memos", text, MAX_MEMOS)
    }
    pub fn remove_memo(&self, id: i64) -> Result<()> {
        remove(&self.conn, "memos", id)
    }
    /// 直近の会話の記憶を消す（人間が画面で承諾したとき）。消した時刻（ミリ秒）を残して返す。
    /// 会話の記録（`chat.db`・Claude Code の transcript）はそのまま残し、
    /// 次に Main session を起動するとき、この時刻より前の会話を渡さない。決まりごと・短期の記憶は変えない。
    pub fn clear_recall(&self) -> Result<i64> {
        let at = now_ms();
        self.set_meta(RECALL_CLEARED_KEY, &at.to_string())?;
        Ok(at)
    }
    /// 直近の会話の記憶を最後に消した時刻（ミリ秒）。消したことが無ければ None。
    pub fn recall_cleared_at(&self) -> Result<Option<i64>> {
        Ok(self
            .get_meta(RECALL_CLEARED_KEY)?
            .and_then(|v| v.parse().ok()))
    }
}

/// 直近の会話の記憶を消した時刻を残す meta の鍵。
const RECALL_CLEARED_KEY: &str = "main_recall_cleared_at";

fn list(conn: &Connection, table: &str) -> Result<Vec<MemoryItem>> {
    query_list(
        conn,
        &format!("SELECT id, text, created_at, updated_at FROM {table} ORDER BY id"),
        [],
        |r| {
            Ok(MemoryItem {
                id: r.get(0)?,
                text: r.get(1)?,
                created_at: r.get(2)?,
                updated_at: r.get(3)?,
            })
        },
    )
}

fn get(conn: &Connection, table: &str, id: i64) -> Result<MemoryItem> {
    list(conn, table)?
        .into_iter()
        .find(|i| i.id == id)
        .ok_or_else(|| Error::NotFound(format!("{} {id}", noun(table))))
}

fn noun(table: &str) -> &'static str {
    if table == "memos" {
        "短期の記憶"
    } else {
        "決まりごと"
    }
}

/// 1 件の文として使えるようにする（前後の空白を除く。空・長すぎるものは Err）。
fn clean(table: &str, text: &str) -> Result<String> {
    let t = text.trim();
    if t.is_empty() {
        return Err(Error::Invalid(format!("{}が空です", noun(table))));
    }
    if t.chars().count() > MAX_ITEM_CHARS {
        return Err(Error::Invalid(format!(
            "{}は 1 件 {MAX_ITEM_CHARS} 文字までです",
            noun(table)
        )));
    }
    Ok(t.to_string())
}

fn add(conn: &Connection, table: &str, text: &str, max: usize) -> Result<MemoryItem> {
    let t = clean(table, text)?;
    let n: i64 = conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))?;
    if n as usize >= max {
        return Err(Error::Invalid(format!(
            "{}は {max} 件までです（要らないものを消してから足してください）",
            noun(table)
        )));
    }
    let now = now_ms();
    conn.execute(
        &format!("INSERT INTO {table} (text, created_at, updated_at) VALUES (?1, ?2, ?2)"),
        params![t, now],
    )?;
    get(conn, table, conn.last_insert_rowid())
}

fn edit(conn: &Connection, table: &str, id: i64, text: &str) -> Result<MemoryItem> {
    let t = clean(table, text)?;
    let n = conn.execute(
        &format!("UPDATE {table} SET text = ?2, updated_at = ?3 WHERE id = ?1"),
        params![id, t, now_ms()],
    )?;
    if n == 0 {
        return Err(Error::NotFound(format!("{} {id}", noun(table))));
    }
    get(conn, table, id)
}

fn remove(conn: &Connection, table: &str, id: i64) -> Result<()> {
    let n = conn.execute(&format!("DELETE FROM {table} WHERE id = ?1"), [id])?;
    if n == 0 {
        return Err(Error::NotFound(format!("{} {id}", noun(table))));
    }
    Ok(())
}

/// 決まりごと（共通とアカウント）の指紋。変わったかどうか（起動中の Main への知らせ）を決めるのに使う。
pub fn rules_fingerprint(common: &[MemoryItem], account: &[MemoryItem]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for (tag, items) in [(b'c', common), (b'a', account)] {
        for i in items {
            for b in [tag]
                .iter()
                .chain(i.id.to_le_bytes().iter())
                .chain(i.text.as_bytes())
                .chain([0u8].iter())
            {
                h = (h ^ *b as u64).wrapping_mul(0x100000001b3);
            }
        }
    }
    h
}

/// 決まりごとを Markdown の箇条書きにする（起動のときの指示・知らせ・MCP の一覧で同じ形にする）。
/// 番号は共通が `c<id>`、アカウントが `a<id>`（MCP で直す・消すときに使う）。
pub fn format_rules(common: &[MemoryItem], account: &[MemoryItem]) -> String {
    let mut s = String::new();
    let mut section = |title: &str, prefix: &str, items: &[MemoryItem]| {
        s.push_str(&format!("### {title}\n"));
        if items.is_empty() {
            s.push_str("（なし）\n");
        }
        for i in items {
            s.push_str(&format!("- [{prefix}{}] {}\n", i.id, one_line(&i.text)));
        }
    };
    section(
        "アカウント共通（人間が ccc2 の画面で編集する）",
        "c",
        common,
    );
    section("このアカウント", "a", account);
    s
}

/// 短期の記憶を箇条書きにする。
pub fn format_memos(memos: &[MemoryItem]) -> String {
    if memos.is_empty() {
        return "（なし）\n".into();
    }
    memos
        .iter()
        .map(|m| format!("- [m{}] {}\n", m.id, one_line(&m.text)))
        .collect()
}

/// 箇条書きの 1 項目に収める（改行は字下げした続きの行にする）。
fn one_line(t: &str) -> String {
    t.trim().replace('\n', "\n  ")
}

/// `c3` / `a12` / `m4` / `12` のような番号を読む。頭の文字は `prefix` と一致するか無いこと。
pub fn parse_item_ref(s: &str, prefix: char) -> Option<i64> {
    let s = s.trim().trim_start_matches('#');
    let s = s.strip_prefix(prefix).unwrap_or(s);
    s.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Board;

    #[test]
    fn common_rules_are_seeded_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = common_rules_path(dir.path());
        assert!(CommonRules::read(&path).unwrap().is_empty(), "無ければ空");
        let c = CommonRules::open(&path).unwrap();
        let first = c.list().unwrap();
        assert_eq!(first.len(), DEFAULT_COMMON_RULES.len());
        // 消しても入れ直さない
        for r in &first {
            c.remove(r.id).unwrap();
        }
        let added = c.add("  共通の好み  ").unwrap();
        assert_eq!(added.text, "共通の好み");
        drop(c);
        let c = CommonRules::open(&path).unwrap();
        assert_eq!(c.list().unwrap().len(), 1);
        // 読むだけで開ける
        let read = CommonRules::read(&path).unwrap();
        assert_eq!(read[0].text, "共通の好み");
    }

    #[test]
    fn account_rules_and_memos() {
        let b = Board::open_in_memory().unwrap();
        let r = b.add_rule("target/ は自動で片付けてよい").unwrap();
        let r = b
            .edit_rule(r.id, "target/ と node_modules/ は片付けてよい")
            .unwrap();
        assert_eq!(b.list_rules().unwrap(), vec![r.clone()]);
        assert!(b.add_rule("   ").is_err());
        assert!(b.add_rule(&"あ".repeat(MAX_ITEM_CHARS + 1)).is_err());
        assert!(b.edit_rule(999, "x").is_err());
        let m = b.add_memo("起動し直した後に X をする").unwrap();
        assert_eq!(b.list_memos().unwrap().len(), 1);
        b.remove_memo(m.id).unwrap();
        assert!(b.list_memos().unwrap().is_empty());
        assert!(b.remove_memo(m.id).is_err());
        b.remove_rule(r.id).unwrap();
        assert!(b.list_rules().unwrap().is_empty());
    }

    #[test]
    fn rules_have_an_upper_limit() {
        let b = Board::open_in_memory().unwrap();
        for i in 0..MAX_RULES {
            b.add_rule(&format!("{i}")).unwrap();
        }
        let e = b.add_rule("もう 1 件").unwrap_err().to_string();
        assert!(e.contains("100 件まで"), "{e}");
    }

    #[test]
    fn fingerprint_and_format() {
        let item = |id, t: &str| MemoryItem {
            id,
            text: t.into(),
            created_at: 0,
            updated_at: 0,
        };
        let c = vec![item(1, "共通")];
        let a = vec![item(2, "自分\n続き")];
        assert_ne!(rules_fingerprint(&c, &a), rules_fingerprint(&a, &c));
        assert_ne!(rules_fingerprint(&c, &a), rules_fingerprint(&c, &[]));
        let s = format_rules(&c, &a);
        assert!(s.contains("- [c1] 共通"), "{s}");
        assert!(s.contains("- [a2] 自分\n  続き"), "{s}");
        assert_eq!(format_memos(&[]), "（なし）\n");
        assert_eq!(parse_item_ref("a12", 'a'), Some(12));
        assert_eq!(parse_item_ref("12", 'a'), Some(12));
        assert_eq!(parse_item_ref("c12", 'a'), None);
    }

    #[test]
    fn clearing_recall_keeps_rules_and_memos() {
        let b = Board::open_in_memory().unwrap();
        assert_eq!(b.recall_cleared_at().unwrap(), None);
        let r = b.add_rule("決まりごと").unwrap();
        let m = b.add_memo("短期の記憶").unwrap();
        let at = b.clear_recall().unwrap();
        assert_eq!(b.recall_cleared_at().unwrap(), Some(at));
        assert_eq!(b.list_rules().unwrap(), vec![r]);
        assert_eq!(b.list_memos().unwrap(), vec![m]);
        // もう一度消すと時刻が新しくなる
        let again = b.clear_recall().unwrap();
        assert!(again >= at);
        assert_eq!(b.recall_cleared_at().unwrap(), Some(again));
    }
}

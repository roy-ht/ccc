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

/// アカウント共通の決まりごとを渡す先（人間が画面で 1 件ごとに選ぶ）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RuleTarget {
    /// Main session にだけ渡す（既定。以前からある決まりごともこれになる）
    #[default]
    Main,
    /// Epic Agent にだけ渡す（普通の Epic と手動の Epic）
    Epic,
    /// Main session と Epic Agent の両方に渡す
    Both,
    /// Main session・Epic Agent と、それらが起こすサブエージェントのすべてに渡す。
    /// system には注入せず、ccc2 が各アカウントの `claude/rules/ccc2-rules.md` に書き出す
    /// （docs/ccc2-profile-skills-design.md 3.2。サブエージェントは system の注入を受け取らないため）
    All,
}

impl RuleTarget {
    pub const ALL: [RuleTarget; 4] = [
        RuleTarget::Main,
        RuleTarget::Epic,
        RuleTarget::Both,
        RuleTarget::All,
    ];

    /// DB に入れる値。
    pub fn key(self) -> &'static str {
        match self {
            RuleTarget::Main => "main",
            RuleTarget::Epic => "epic",
            RuleTarget::Both => "both",
            RuleTarget::All => "all",
        }
    }

    /// DB の値から読む（知らない値は Main にする）。
    pub fn from_key(s: &str) -> RuleTarget {
        match s {
            "epic" => RuleTarget::Epic,
            "both" => RuleTarget::Both,
            "all" => RuleTarget::All,
            _ => RuleTarget::Main,
        }
    }

    /// 画面・一覧に出す名前。
    pub fn label(self) -> &'static str {
        match self {
            RuleTarget::Main => "Main",
            RuleTarget::Epic => "Epic Agent",
            RuleTarget::Both => "両方",
            RuleTarget::All => "すべて",
        }
    }

    /// Main session に届くか（注入でもファイルでも）。
    pub fn to_main(self) -> bool {
        matches!(self, RuleTarget::Main | RuleTarget::Both | RuleTarget::All)
    }

    /// Epic Agent に届くか（注入でもファイルでも）。
    pub fn to_epic(self) -> bool {
        matches!(self, RuleTarget::Epic | RuleTarget::Both | RuleTarget::All)
    }

    /// system（`--append-system-prompt`）に注入するか。「すべて」はファイルに書き出すので注入しない（二重にしない）。
    pub fn injected(self) -> bool {
        self != RuleTarget::All
    }
}

/// 決まりごと・短期の記憶の 1 件。
#[derive(Debug, Clone, PartialEq)]
pub struct MemoryItem {
    pub id: i64,
    pub text: String,
    pub created_at: i64,
    pub updated_at: i64,
    /// 渡す先。アカウント共通の決まりごとだけが使う（アカウントの決まりごと・短期の記憶は常に Main）
    pub target: RuleTarget,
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
    steps: &[
        // 版 2: 渡す先（main / epic / both）。前からあるものは今までどおり Main にだけ渡す
        "ALTER TABLE rules ADD COLUMN target TEXT NOT NULL DEFAULT 'main';",
    ],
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
        // 読むだけなので移行はしない。渡す先の列が無い古い版は、すべて Main とみなす
        if v < 2 {
            return list(&conn, "rules");
        }
        list_common(&conn)
    }

    pub fn list(&self) -> Result<Vec<MemoryItem>> {
        list_common(&self.conn)
    }
    pub fn add(&self, text: &str, target: RuleTarget) -> Result<MemoryItem> {
        let id = add(&self.conn, "rules", text, MAX_RULES)?.id;
        self.set_target(id, target)
    }
    pub fn edit(&self, id: i64, text: &str) -> Result<MemoryItem> {
        edit(&self.conn, "rules", id, text)?;
        self.get(id)
    }
    /// 渡す先を変える（本文と更新の時刻は変えない）。
    pub fn set_target(&self, id: i64, target: RuleTarget) -> Result<MemoryItem> {
        let n = self.conn.execute(
            "UPDATE rules SET target = ?2 WHERE id = ?1",
            params![id, target.key()],
        )?;
        if n == 0 {
            return Err(Error::NotFound(format!("決まりごと {id}")));
        }
        self.get(id)
    }
    pub fn remove(&self, id: i64) -> Result<()> {
        remove(&self.conn, "rules", id)
    }
    fn get(&self, id: i64) -> Result<MemoryItem> {
        self.list()?
            .into_iter()
            .find(|i| i.id == id)
            .ok_or_else(|| Error::NotFound(format!("決まりごと {id}")))
    }
}

/// 共通の決まりごと（渡す先を含む。古い順）。
fn list_common(conn: &Connection) -> Result<Vec<MemoryItem>> {
    query_list(
        conn,
        "SELECT id, text, created_at, updated_at, target FROM rules ORDER BY id",
        [],
        |r| {
            Ok(MemoryItem {
                id: r.get(0)?,
                text: r.get(1)?,
                created_at: r.get(2)?,
                updated_at: r.get(3)?,
                target: RuleTarget::from_key(&r.get::<_, String>(4)?),
            })
        },
    )
}

/// アカウントの決まりごとの渡す先は Main か すべて（Epic Agent・両方は共通の決まりごとだけ）。
pub const ACCOUNT_TARGETS: [RuleTarget; 2] = [RuleTarget::Main, RuleTarget::All];

fn account_target_ok(target: RuleTarget) -> Result<()> {
    if ACCOUNT_TARGETS.contains(&target) {
        Ok(())
    } else {
        Err(Error::Invalid(format!(
            "このアカウントの決まりごとの渡す先は Main か すべて です（{}）",
            target.label()
        )))
    }
}

/// Epic Agent に渡す共通の決まりごと（渡す先が Epic Agent・両方のもの）。
pub fn epic_rules(common: &[MemoryItem]) -> Vec<MemoryItem> {
    common
        .iter()
        .filter(|i| i.target.to_epic())
        .cloned()
        .collect()
}

impl crate::Board {
    /// このアカウントの決まりごと（渡す先を含む。古い順）。
    pub fn list_rules(&self) -> Result<Vec<MemoryItem>> {
        list_common(&self.conn)
    }
    /// このアカウントの決まりごとを足す（渡す先は Main）。
    pub fn add_rule(&self, text: &str) -> Result<MemoryItem> {
        self.add_rule_to(text, RuleTarget::Main)
    }
    /// このアカウントの決まりごとを、渡す先を決めて足す（Main / すべて だけ）。
    pub fn add_rule_to(&self, text: &str, target: RuleTarget) -> Result<MemoryItem> {
        account_target_ok(target)?;
        let id = add(&self.conn, "rules", text, MAX_RULES)?.id;
        self.set_rule_target(id, target)
    }
    pub fn edit_rule(&self, id: i64, text: &str) -> Result<MemoryItem> {
        edit(&self.conn, "rules", id, text)?;
        self.rule(id)
    }
    /// このアカウントの決まりごとの渡す先を変える（Main / すべて だけ。本文と更新の時刻は変えない）。
    pub fn set_rule_target(&self, id: i64, target: RuleTarget) -> Result<MemoryItem> {
        account_target_ok(target)?;
        let n = self.conn.execute(
            "UPDATE rules SET target = ?2 WHERE id = ?1",
            params![id, target.key()],
        )?;
        if n == 0 {
            return Err(Error::NotFound(format!("決まりごと {id}")));
        }
        self.rule(id)
    }
    fn rule(&self, id: i64) -> Result<MemoryItem> {
        self.list_rules()?
            .into_iter()
            .find(|i| i.id == id)
            .ok_or_else(|| Error::NotFound(format!("決まりごと {id}")))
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
    pub fn edit_memo(&self, id: i64, text: &str) -> Result<MemoryItem> {
        edit(&self.conn, "memos", id, text)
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
                target: RuleTarget::Main,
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

/// Main session に関係する決まりごとの指紋。変わったかどうか（起動中の Main への知らせ）を決めるのに使う。
/// 共通の決まりごとのうち Epic Agent にだけ渡すものは、番号と渡す先だけを数える
/// （本文を直しても Main には知らせない。Main に渡す・渡さないが変わったときは知らせる）。
pub fn rules_fingerprint(common: &[MemoryItem], account: &[MemoryItem]) -> u64 {
    fingerprint_of([(b'c', common), (b'a', account)], |tag, i| {
        tag == b'a' || i.target.to_main()
    })
}

/// Epic Agent に渡す共通の決まりごとの指紋（起動中の Epic Agent への知らせに使う）。
pub fn epic_rules_fingerprint(common: &[MemoryItem]) -> u64 {
    let epic = epic_rules(common);
    fingerprint_of([(b'c', epic.as_slice())], |_, _| true)
}

/// FNV-1a。`with_text` が偽の項目は番号と渡す先だけを数える。
fn fingerprint_of<'a>(
    groups: impl IntoIterator<Item = (u8, &'a [MemoryItem])>,
    with_text: impl Fn(u8, &MemoryItem) -> bool,
) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for (tag, items) in groups {
        for i in items {
            let text: &[u8] = if with_text(tag, i) {
                i.text.as_bytes()
            } else {
                &[]
            };
            for b in [tag, i.target.key().as_bytes()[0]]
                .iter()
                .chain(i.id.to_le_bytes().iter())
                .chain(text)
                .chain([0u8].iter())
            {
                h = (h ^ *b as u64).wrapping_mul(0x100000001b3);
            }
        }
    }
    h
}

/// 決まりごとの一覧をどこに出すか（Epic Agent にだけ渡す共通の決まりごとの扱いが違う）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RulesView {
    /// Main session の起動のときの指示: Epic Agent にだけ渡すものは入れない
    MainPrompt,
    /// 起動中の Main session への知らせ: Epic Agent にだけ渡すものは番号だけ
    MainNotice,
    /// MCP の rules の一覧: すべて（渡す先つき）
    List,
}

/// 決まりごとを Markdown の箇条書きにする（起動のときの指示・知らせ・MCP の一覧で同じ形にする）。
/// 番号は共通が `c<id>`、アカウントが `a<id>`（MCP で直す・消すときに使う）。共通の決まりごとには渡す先を添える。
pub fn format_rules(common: &[MemoryItem], account: &[MemoryItem], view: RulesView) -> String {
    let (to_main, epic_only): (Vec<&MemoryItem>, Vec<&MemoryItem>) =
        common.iter().partition(|i| i.target.to_main());
    // 起動のときの指示には「すべて」を入れない（claude/rules/ccc2-rules.md で読み込まれる）
    let (to_main, in_file): (Vec<&MemoryItem>, Vec<&MemoryItem>) = to_main
        .into_iter()
        .partition(|i| view != RulesView::MainPrompt || i.target.injected());
    let mut s = String::from("### アカウント共通（人間が ccc2 の画面で編集する）\n");
    if to_main.is_empty() && in_file.is_empty() {
        s.push_str("（なし）\n");
    }
    if !in_file.is_empty() {
        s.push_str(&format!(
            "（このほか、渡す先「すべて」の {} は、ユーザーの設定の rules（ccc2-rules.md）として読み込まれています。同じく必ず守ってください）\n",
            in_file
                .iter()
                .map(|i| format!("c{}", i.id))
                .collect::<Vec<_>>()
                .join("・")
        ));
    }
    for i in to_main {
        s.push_str(&format!(
            "- [c{}]（渡す先: {}）{}\n",
            i.id,
            target_note(i.target),
            one_line(&i.text)
        ));
    }
    match view {
        RulesView::MainPrompt => {}
        _ if epic_only.is_empty() => {}
        RulesView::MainNotice => s.push_str(&format!(
            "（このほか、Epic Agent にだけ渡すもの: {}。あなたへの約束ではありません。本文は rules の list で見られます）\n",
            epic_only
                .iter()
                .map(|i| format!("c{}", i.id))
                .collect::<Vec<_>>()
                .join("・")
        )),
        RulesView::List => {
            s.push_str(
                "### アカウント共通のうち Epic Agent にだけ渡すもの（Main session への約束ではない）\n",
            );
            for i in epic_only {
                s.push_str(&format!("- [c{}]（渡す先: Epic Agent）{}\n", i.id, one_line(&i.text)));
            }
        }
    }
    s.push_str("### このアカウント（渡す先: Main か すべて）\n");
    let (mine, mine_in_file): (Vec<&MemoryItem>, Vec<&MemoryItem>) = account
        .iter()
        .partition(|i| view != RulesView::MainPrompt || i.target.injected());
    if mine.is_empty() && mine_in_file.is_empty() {
        s.push_str("（なし）\n");
    }
    if !mine_in_file.is_empty() {
        s.push_str(&format!(
            "（このほか、渡す先「すべて」の {} は、ユーザーの設定の rules（ccc2-rules.md）として読み込まれています。同じく必ず守ってください）\n",
            mine_in_file
                .iter()
                .map(|i| format!("a{}", i.id))
                .collect::<Vec<_>>()
                .join("・")
        ));
    }
    for i in mine {
        if i.target == RuleTarget::All {
            s.push_str(&format!(
                "- [a{}]（渡す先: {}）{}\n",
                i.id,
                target_note(i.target),
                one_line(&i.text)
            ));
        } else {
            s.push_str(&format!("- [a{}] {}\n", i.id, one_line(&i.text)));
        }
    }
    s
}

/// 一覧に添える渡す先の説明。
fn target_note(t: RuleTarget) -> &'static str {
    match t {
        RuleTarget::Main => "Main",
        RuleTarget::Epic => "Epic Agent",
        RuleTarget::Both => "Main・Epic Agent の両方",
        RuleTarget::All => "すべて（サブエージェントにも）",
    }
}

/// 決まりごとの 1 件を、差分の知らせで比べる形にしたもの（番号・添える説明・本文）。
struct DiffEntry {
    label: String,
    note: String,
    body: Option<String>,
}

/// 前と今の一覧（`DiffEntry` の列）を比べ、直した・足した・消したを 1 行ずつ返す（今の一覧の順、消したものは後ろ）。
fn diff_lines(old: &[DiffEntry], new: &[DiffEntry]) -> Vec<String> {
    let line = |e: &DiffEntry, verb: &str| match &e.body {
        Some(b) => format!("- {} を{verb}{}: {b}", e.label, e.note),
        None => format!("- {} を{verb}{}", e.label, e.note),
    };
    let mut out = vec![];
    for n in new {
        match old.iter().find(|o| o.label == n.label) {
            None => out.push(line(n, "足しました")),
            Some(o) if o.note != n.note || o.body != n.body => out.push(line(n, "直しました")),
            Some(_) => {}
        }
    }
    for o in old {
        if !new.iter().any(|n| n.label == o.label) {
            out.push(format!("- {} を消しました", o.label));
        }
    }
    out
}

/// Main session から見た決まりごと（`format_rules` の MainNotice と同じ見え方）。
/// Epic Agent にだけ渡す共通の決まりごとは本文を入れない（本文を直しても差分にならない。指紋と同じ）。
fn main_entries(common: &[MemoryItem], account: &[MemoryItem]) -> Vec<DiffEntry> {
    let c = common.iter().map(|i| {
        if i.target.to_main() {
            DiffEntry {
                label: format!("c{}", i.id),
                note: format!("（渡す先: {}）", target_note(i.target)),
                body: Some(one_line(&i.text)),
            }
        } else {
            DiffEntry {
                label: format!("c{}", i.id),
                note: "（Epic Agent にだけ渡すもの。あなたへの約束ではありません。本文は rules の list で見られます）"
                    .into(),
                body: None,
            }
        }
    });
    let a = account.iter().map(|i| DiffEntry {
        label: format!("a{}", i.id),
        note: if i.target == RuleTarget::All {
            format!("（渡す先: {}）", target_note(i.target))
        } else {
            String::new()
        },
        body: Some(one_line(&i.text)),
    });
    c.chain(a).collect()
}

/// Main session に知らせる決まりごとの差分（前に渡した一覧 → 今の一覧）。変わったものが無ければ空。
pub fn main_rules_diff(
    old: (&[MemoryItem], &[MemoryItem]),
    new: (&[MemoryItem], &[MemoryItem]),
) -> Vec<String> {
    diff_lines(&main_entries(old.0, old.1), &main_entries(new.0, new.1))
}

/// Epic Agent に知らせる決まりごとの差分（`common` はアカウント共通の決まりごと全部。渡す先が Epic Agent・両方のものを比べる）。
pub fn epic_rules_diff(old: &[MemoryItem], new: &[MemoryItem]) -> Vec<String> {
    let entries = |c: &[MemoryItem]| -> Vec<DiffEntry> {
        epic_rules(c)
            .iter()
            .map(|i| DiffEntry {
                label: format!("c{}", i.id),
                note: String::new(),
                body: Some(one_line(&i.text)),
            })
            .collect()
    };
    diff_lines(&entries(old), &entries(new))
}

/// Epic Agent の役割の説明に足す「人間の決まりごと」の節（渡す先が Epic Agent・両方のもの。無ければ空）。
pub fn epic_rules_section(common: &[MemoryItem]) -> String {
    let all = epic_rules(common);
    let (rules, in_file): (Vec<&MemoryItem>, Vec<&MemoryItem>) =
        all.iter().partition(|i| i.target.injected());
    if rules.is_empty() {
        return String::new();
    }
    let mut s = String::from(
        "\n# 人間の決まりごと（アカウント共通）\n\n\
         人間が ccc2 の設定の画面で、Epic Agent に渡すと決めた約束です。必ず守ってください。\
         Project の追加の指示と同じく、ほかの指示（ユーザーの設定の CLAUDE.md など）より優先します\
         （ただし ccc2 の Epic Agent の役割の説明と食い違うときは、ask で相談します）。\n\n",
    );
    for i in rules {
        s.push_str(&format!("- [c{}] {}\n", i.id, one_line(&i.text)));
    }
    if !in_file.is_empty() {
        s.push_str(&format!(
            "- （このほか {} は、ユーザーの設定の rules（ccc2-rules.md）として読み込まれています）\n",
            in_file
                .iter()
                .map(|i| format!("c{}", i.id))
                .collect::<Vec<_>>()
                .join("・")
        ));
    }
    s
}

/// 各アカウントの `claude/rules/` に書き出すファイルの名前（profile の rules/ に同じ名前があっても、こちらを使う）。
pub const ALL_RULES_FILE: &str = "rules/ccc2-rules.md";

/// 渡す先「すべて」の共通の決まりごとを書き出す中身（無ければ None）。
/// Claude Code は `paths` の無い rules を CLAUDE.md と同じく会話の最初に読み、サブエージェントにも渡す。
/// `account` はそのアカウントの決まりごと（`a<n>`。渡す先が すべて のものだけを書く）。
pub fn all_rules_file(common: &[MemoryItem], account: &[MemoryItem]) -> Option<String> {
    let rules: Vec<(char, &MemoryItem)> = common
        .iter()
        .map(|i| ('c', i))
        .chain(account.iter().map(|i| ('a', i)))
        .filter(|(_, i)| i.target == RuleTarget::All)
        .collect();
    if rules.is_empty() {
        return None;
    }
    let mut s = String::from(
        "# 人間の決まりごと（ccc2）\n\n\
         人間が ccc2 の設定の画面で「すべて」に渡すと決めた約束です（このファイルは ccc2 が書き出します。直すのは ccc2 の設定の画面だけ）。\
         必ず守ってください。ほかの指示より優先します。\n\n",
    );
    for (tag, i) in rules {
        s.push_str(&format!("- [{tag}{}] {}\n", i.id, one_line(&i.text)));
    }
    Some(s)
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
        let added = c.add("  共通の好み  ", RuleTarget::Main).unwrap();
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
            target: RuleTarget::Main,
        };
        let c = vec![item(1, "共通")];
        let a = vec![item(2, "自分\n続き")];
        assert_ne!(rules_fingerprint(&c, &a), rules_fingerprint(&a, &c));
        assert_ne!(rules_fingerprint(&c, &a), rules_fingerprint(&c, &[]));
        let s = format_rules(&c, &a, RulesView::MainPrompt);
        assert!(s.contains("- [c1]（渡す先: Main）共通"), "{s}");
        assert!(s.contains("- [a2] 自分\n  続き"), "{s}");
        assert_eq!(format_memos(&[]), "（なし）\n");
        assert_eq!(parse_item_ref("a12", 'a'), Some(12));
        assert_eq!(parse_item_ref("12", 'a'), Some(12));
        assert_eq!(parse_item_ref("c12", 'a'), None);
    }

    /// 版 1 の rules.db（渡す先の列が無い）は、開くと前からある決まりごとがすべて Main になる。
    /// 読むだけ（移行しない）でも Main とみなす
    #[test]
    fn old_common_rules_become_main() {
        let dir = tempfile::tempdir().unwrap();
        let path = common_rules_path(dir.path());
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch(COMMON_BASE).unwrap();
            c.execute_batch(
                "INSERT INTO rules (text, created_at, updated_at) VALUES ('前からある約束', 1, 1);
                 INSERT INTO meta (key, value) VALUES ('seeded', '1');
                 PRAGMA user_version = 1;",
            )
            .unwrap();
        }
        let read = CommonRules::read(&path).unwrap();
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].target, RuleTarget::Main);
        let c = CommonRules::open(&path).unwrap();
        let list = c.list().unwrap();
        assert_eq!(list.len(), 1, "最初の内容を入れ直さない");
        assert_eq!(
            (list[0].text.as_str(), list[0].target),
            ("前からある約束", RuleTarget::Main)
        );
        // 渡す先を変えて保存できる（本文と時刻は変えない）
        let r = c.set_target(list[0].id, RuleTarget::Epic).unwrap();
        assert_eq!((r.target, r.updated_at), (RuleTarget::Epic, 1));
        assert_eq!(
            CommonRules::read(&path).unwrap()[0].target,
            RuleTarget::Epic
        );
        // 直しても渡す先は残る
        let r = c.edit(r.id, "直した約束").unwrap();
        assert_eq!(r.target, RuleTarget::Epic);
        let n = c.add("両方の約束", RuleTarget::Both).unwrap();
        assert_eq!(n.target, RuleTarget::Both);
        assert!(c.set_target(999, RuleTarget::Main).is_err());
    }

    /// 渡す先で分ける: Main の指示には Main・両方だけ、Epic Agent の節には Epic Agent・両方だけ
    #[test]
    fn rules_are_split_by_target() {
        let item = |id, t: &str, target| MemoryItem {
            id,
            text: t.into(),
            created_at: 0,
            updated_at: 0,
            target,
        };
        let c = vec![
            item(1, "Main だけ", RuleTarget::Main),
            item(2, "Epic だけ", RuleTarget::Epic),
            item(3, "両方", RuleTarget::Both),
        ];
        let a = vec![item(4, "アカウント", RuleTarget::Main)];
        let p = format_rules(&c, &a, RulesView::MainPrompt);
        assert!(p.contains("[c1]（渡す先: Main）Main だけ"), "{p}");
        assert!(
            p.contains("[c3]（渡す先: Main・Epic Agent の両方）両方"),
            "{p}"
        );
        assert!(!p.contains("[c2]") && !p.contains("Epic だけ"), "{p}");
        assert!(p.contains("[a4] アカウント"), "{p}");
        let n = format_rules(&c, &a, RulesView::MainNotice);
        assert!(n.contains("Epic Agent にだけ渡すもの: c2"), "{n}");
        assert!(!n.contains("Epic だけ"), "{n}");
        let l = format_rules(&c, &a, RulesView::List);
        assert!(l.contains("[c2]（渡す先: Epic Agent）Epic だけ"), "{l}");
        let e = epic_rules_section(&c);
        assert!(
            e.contains("- [c2] Epic だけ") && e.contains("- [c3] 両方"),
            "{e}"
        );
        assert!(!e.contains("Main だけ") && !e.contains("[a4]"), "{e}");
        assert_eq!(epic_rules_section(&c[..1]), "");

        // Main の指紋: Epic Agent にだけ渡すものの本文は数えない。渡す先が変われば変わる
        let fp = rules_fingerprint(&c, &a);
        let mut c2 = c.clone();
        c2[1].text = "Epic だけ（直した）".into();
        assert_eq!(rules_fingerprint(&c2, &a), fp);
        assert_ne!(epic_rules_fingerprint(&c2), epic_rules_fingerprint(&c));
        c2[1].target = RuleTarget::Both;
        assert_ne!(rules_fingerprint(&c2, &a), fp);
        // Epic の指紋: Main だけのものを直しても変わらない
        let mut c3 = c.clone();
        c3[0].text = "Main だけ（直した）".into();
        assert_eq!(epic_rules_fingerprint(&c3), epic_rules_fingerprint(&c));
    }

    /// 差分: 直した・足した・消した。Epic Agent にだけ渡すものは Main には本文を出さず、渡す先が変われば直したとして出す
    #[test]
    fn rules_diff_lists_edits_additions_and_removals() {
        let item = |id, t: &str, target| MemoryItem {
            id,
            text: t.into(),
            created_at: 0,
            updated_at: 0,
            target,
        };
        let old_c = vec![
            item(1, "そのまま", RuleTarget::Main),
            item(3, "消す", RuleTarget::Both),
            item(4, "直す前", RuleTarget::Main),
            item(5, "Epic だけ", RuleTarget::Epic),
        ];
        let old_a = vec![item(1, "アカウント", RuleTarget::Main)];
        let new_c = vec![
            item(1, "そのまま", RuleTarget::Main),
            item(4, "直した後", RuleTarget::Main),
            item(5, "Epic だけ（直した）", RuleTarget::Epic),
        ];
        let new_a = vec![
            item(1, "アカウント", RuleTarget::Main),
            item(2, "足した", RuleTarget::Main),
        ];
        let d = main_rules_diff((&old_c, &old_a), (&new_c, &new_a));
        assert_eq!(
            d,
            [
                "- c4 を直しました（渡す先: Main）: 直した後",
                "- a2 を足しました: 足した",
                "- c3 を消しました",
            ]
        );
        // 渡す先を Epic Agent だけに変えた
        let mut moved = new_c.clone();
        moved[1].target = RuleTarget::Epic;
        let d = main_rules_diff((&new_c, &new_a), (&moved, &new_a));
        assert_eq!(d.len(), 1);
        assert!(
            d[0].starts_with("- c4 を直しました（Epic Agent にだけ渡すもの"),
            "{d:?}"
        );
        assert!(!d[0].contains("直した後"), "{d:?}");
        assert!(main_rules_diff((&new_c, &new_a), (&new_c, &new_a)).is_empty());
        // Epic Agent への差分は渡す先が Epic Agent・両方のものだけ
        let d = epic_rules_diff(&old_c, &new_c);
        assert_eq!(
            d,
            [
                "- c5 を直しました: Epic だけ（直した）",
                "- c3 を消しました"
            ]
        );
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

    #[test]
    fn rules_for_everyone_are_not_injected_but_written_out() {
        let mk = |id, text: &str, target| MemoryItem {
            id,
            text: text.into(),
            created_at: 0,
            updated_at: 0,
            target,
        };
        let common = vec![
            mk(1, "Main だけ", RuleTarget::Main),
            mk(2, "Epic だけ", RuleTarget::Epic),
            mk(3, "すべての約束\n二行目", RuleTarget::All),
        ];
        assert_eq!(RuleTarget::from_key("all"), RuleTarget::All);
        assert!(RuleTarget::All.to_main() && RuleTarget::All.to_epic());
        assert!(!RuleTarget::All.injected());
        // Main の起動の指示には本文を入れず、番号だけ添える
        let p = format_rules(&common, &[], RulesView::MainPrompt);
        assert!(p.contains("Main だけ"));
        assert!(!p.contains("すべての約束"));
        assert!(p.contains("c3 は、ユーザーの設定の rules"));
        // 一覧・知らせには本文ごと出す
        let l = format_rules(&common, &[], RulesView::List);
        assert!(l.contains("[c3]（渡す先: すべて（サブエージェントにも））すべての約束"));
        // Epic Agent の役割の説明にも本文を入れない
        let e = epic_rules_section(&common);
        assert!(e.contains("Epic だけ") && !e.contains("すべての約束") && e.contains("c3"));
        // 書き出すファイル
        let f = all_rules_file(&common, &[]).unwrap();
        assert!(f.contains("- [c3] すべての約束\n  二行目\n"));
        assert!(!f.contains("Main だけ"));
        assert!(all_rules_file(&common[..2], &[]).is_none());
        // アカウントの「すべて」も合わせて書く
        let mine = vec![
            mk(4, "アカウントの約束", RuleTarget::All),
            mk(5, "Main の約束", RuleTarget::Main),
        ];
        let f = all_rules_file(&common, &mine).unwrap();
        assert!(f.contains("- [c3] すべての約束") && f.contains("- [a4] アカウントの約束"));
        assert!(!f.contains("Main の約束"));
        let p = format_rules(&common, &mine, RulesView::MainPrompt);
        assert!(p.contains("a4 は、ユーザーの設定の rules") && !p.contains("アカウントの約束"));
        assert!(p.contains("[a5] Main の約束"));
        let l = format_rules(&common, &mine, RulesView::List);
        assert!(l.contains("[a4]（渡す先: すべて（サブエージェントにも））アカウントの約束"));
        // 知らせ（差分）には届く
        assert_eq!(epic_rules(&common).len(), 2);
    }

    #[test]
    fn account_rules_have_main_or_all_targets() {
        let b = crate::Board::open_in_memory().unwrap();
        let a = b.add_rule("前からの約束").unwrap();
        assert_eq!(a.target, RuleTarget::Main);
        let all = b.add_rule_to("すべての約束", RuleTarget::All).unwrap();
        assert_eq!(all.target, RuleTarget::All);
        // Epic Agent・両方は共通の決まりごとだけ
        assert!(b.add_rule_to("x", RuleTarget::Both).is_err());
        assert!(b.set_rule_target(a.id, RuleTarget::Epic).is_err());
        let a2 = b.set_rule_target(a.id, RuleTarget::All).unwrap();
        assert_eq!(a2.target, RuleTarget::All);
        // 直しても渡す先は変わらない
        assert_eq!(b.edit_rule(a.id, "直した").unwrap().target, RuleTarget::All);
        assert_eq!(b.list_rules().unwrap().len(), 2);
    }
}

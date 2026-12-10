//! plugin の道具（Main session だけ。docs/ccc2-plugins.md）。
//!
//! - 道具は「人間の確認」を作るだけで戻る。入れる・外す・上げるのは、人間が画面で承認した後の ccc2
//! - 承認・拒否・結果は [ccc] の知らせで届く
//! - アカウントのレベルより高い plugin は、一覧にも検索にも名前を出さない（D3）

use crate::Peers;
use crate::tools::tool;
use ccc2_board::files::read_levels;
use ccc2_board::plugins::request::{NewPluginRequest, parse_request_ref};
use ccc2_board::plugins::source::{self, Candidate};
use ccc2_board::plugins::update;
use ccc2_board::plugins::{Catalog, PluginOp, Selection, Target, Usable, split_key, usable};
use ccc2_board::{Board, Level};
use serde_json::{Value, json};
use std::path::PathBuf;

pub fn list() -> Vec<Value> {
    let s = |d: &str| json!({"type": "string", "description": d});
    vec![
        tool(
            "plugin_list",
            "このアカウントで使っている plugin（バージョン・出す先・レベル・同梱の MCP・束に入らない理由）と、確認待ちの依頼を見る。",
            json!({}),
            &[],
        ),
        tool(
            "plugin_search",
            "入れられる plugin を手元から探す（ccc2 の台帳・このアカウントの claude に入っているもの・store が知っている marketplace の一覧。取り直しはしない）。",
            json!({"query": s("名前・説明・marketplace に含む文字（空なら全部）")}),
            &[],
        ),
        tool(
            "plugin_install_request",
            "plugin を入れる確認を人間に出す（入れるのは人間が画面で承認した後の ccc2。すぐ戻る）。結果は [ccc] の知らせで届く。",
            json!({
                "plugin": s("plugin の名前（name か name@marketplace）"),
                "to": {"type": "string", "enum": ["main", "worker", "both"], "description": "出す先（main: Main session / worker: Epic Agent / both: 両方。既定 both）"},
                "reason": s("入れる理由（人間の確認に出す）"),
            }),
            &["plugin", "reason"],
        ),
        tool(
            "plugin_remove_request",
            "plugin を外す確認を人間に出す（外すのは人間が承認した後の ccc2。すぐ戻る）。",
            json!({
                "plugin": s("plugin の名前（name か name@marketplace）"),
                "reason": s("外す理由"),
            }),
            &["plugin"],
        ),
        tool(
            "plugin_update_request",
            "登録一覧の plugin を新しいバージョンに上げる確認を人間に出す（手元の claude・marketplace の置き場所から新しいものを探す。ネットワークは使わない）。新しいものが無ければ理由を返す。上げるのは人間が画面で差分を見て承認した後の ccc2（すぐ戻る）。",
            json!({
                "plugin": s("plugin の名前（name か name@marketplace）"),
                "reason": s("上げる理由（人間の確認に出す）"),
            }),
            &["plugin", "reason"],
        ),
        tool(
            "plugin_request_withdraw",
            "確認待ちの plugin の依頼を取り下げる。",
            json!({"request": s("依頼の番号（例: P3）")}),
            &["request"],
        ),
    ]
}

/// アカウントの文脈（保存場所・レベル・台帳）。
struct Ctx {
    root: PathBuf,
    account_dir: PathBuf,
    level: Level,
    catalog: Catalog,
}

impl Ctx {
    fn load(p: &Peers) -> Result<Ctx, String> {
        // レベルが分からなければ一番低いものとして扱う（上のレベルの plugin を出さない）
        let level = read_levels(&p.root)
            .ok()
            .and_then(|m| m.get(&p.me).copied())
            .unwrap_or(Level::B);
        Ok(Ctx {
            account_dir: p.root.join("accounts").join(sanitize(&p.me)),
            catalog: Catalog::load(&p.root)?,
            root: p.root.clone(),
            level,
        })
    }

    /// このアカウントに出してよい候補。
    fn candidates(&self) -> Vec<Candidate> {
        source::visible_candidates(&self.root, &self.account_dir, &self.catalog, self.level)
    }
}

/// アカウントの保存場所の名前（ccc2 の config::sanitize と同じ）。
pub(crate) fn sanitize(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn e(err: impl std::fmt::Display) -> String {
    err.to_string()
}

fn plugin_list(board: &Board, p: &Peers) -> Result<String, String> {
    let ctx = Ctx::load(p)?;
    let sel = Selection::load(&ctx.account_dir)?;
    let mut out = format!(
        "## このアカウント（レベル {}）で使う plugin\n",
        ctx.level.label()
    );
    let mut shown = 0;
    for u in &sel.plugins {
        let r = usable(&ctx.catalog, u, ctx.level);
        // レベルで出せないものは名前も出さない
        if matches!(r, Usable::LevelTooHigh { .. }) {
            continue;
        }
        shown += 1;
        match r {
            Usable::Yes(c) => {
                out.push_str(&format!(
                    "- {}（バージョン {}・レベル {}）出す先: {}",
                    u.id,
                    c.version,
                    c.level.label(),
                    u.to.label()
                ));
                if !c.mcp.is_empty() {
                    out.push_str(&format!(
                        "・同梱の MCP: {}{}",
                        c.mcp
                            .iter()
                            .map(|m| m.name.as_str())
                            .collect::<Vec<_>>()
                            .join(", "),
                        if u.mcp { "" } else { "（切っている）" }
                    ));
                }
                out.push('\n');
            }
            other => out.push_str(&format!(
                "- {}: 束に入りません。{}\n",
                u.id,
                other.reason().unwrap_or_default()
            )),
        }
    }
    if shown == 0 {
        out.push_str("（なし）\n");
    }
    let reqs = board.plugin_requests_active().map_err(e)?;
    if !reqs.is_empty() {
        out.push_str("\n## 依頼\n");
        for r in reqs {
            out.push_str(&format!(
                "- {} {} を{}（{}）\n",
                r.label(),
                r.plugin,
                r.op.label(),
                r.state.label()
            ));
        }
    }
    out.push_str("\n変更は Main session に効かせるには起動し直しが要り、Epic Agent は次に起動するときから効きます。");
    Ok(out)
}

fn plugin_search(p: &Peers, args: &Value) -> Result<String, String> {
    let ctx = Ctx::load(p)?;
    let cands = ctx.candidates();
    let q = args["query"].as_str().unwrap_or("");
    let hits = source::search(&cands, q);
    if hits.is_empty() {
        return Ok(format!(
            "「{q}」に当たる plugin は手元にありません（新しい marketplace は人間が画面で足します。marketplace の取り直しも画面から）。"
        ));
    }
    let sel = Selection::load(&ctx.account_dir)?;
    let mut out = String::new();
    for c in hits.iter().take(50) {
        let using = if sel.get(&c.key()).is_some() {
            "（使用中）"
        } else {
            ""
        };
        out.push_str(&format!(
            "- {}{using} バージョン {}・{}{}\n",
            c.key(),
            if c.version.is_empty() {
                "不明"
            } else {
                &c.version
            },
            c.from.label(),
            if c.description.is_empty() {
                String::new()
            } else {
                format!("・{}", c.description)
            }
        ));
    }
    if hits.len() > 50 {
        out.push_str(&format!(
            "（ほか {} 件。query で絞ってください）\n",
            hits.len() - 50
        ));
    }
    Ok(out)
}

fn install_request(board: &Board, p: &Peers, args: &Value) -> Result<String, String> {
    let ctx = Ctx::load(p)?;
    let key = args["plugin"].as_str().unwrap_or("").trim();
    if key.is_empty() {
        return Err("plugin（名前）が要ります".into());
    }
    let reason = args["reason"].as_str().unwrap_or("").trim();
    if reason.is_empty() {
        return Err("reason（入れる理由。人間の確認に出します）が要ります".into());
    }
    let to = Target::parse(args["to"].as_str().unwrap_or(""))
        .ok_or("to は main / worker / both のどれかです")?;
    let cands = ctx.candidates();
    let c = source::resolve(&cands, key)?;
    let sel = Selection::load(&ctx.account_dir)?;
    if sel.get(&c.key()).is_some_and(|u| u.to == to) {
        return Ok(format!(
            "{} は既に使っています（出す先: {}）。",
            c.key(),
            to.label()
        ));
    }
    let r = board
        .add_plugin_request(&NewPluginRequest {
            op: Some(PluginOp::Install),
            plugin: c.key(),
            target: to.as_str().into(),
            reason: reason.into(),
            source: c.from.as_str().into(),
            detail: source::install_detail(
                &ctx.account_dir,
                &ctx.catalog,
                ctx.level,
                &c,
                to,
                reason,
            ),
        })
        .map_err(e)?;
    Ok(format!(
        "人間に確認を出しました（{}: {} を入れる・出す先 {}）。設定の画面の「plugin」の欄で承認されたら、ccc2 が入れて [ccc] の知らせで伝えます（待たずに作業を続けてください）。人間には「設定 → plugin で確認してください」と伝えてください。",
        r.label(),
        c.key(),
        to.label()
    ))
}

fn remove_request(board: &Board, p: &Peers, args: &Value) -> Result<String, String> {
    let ctx = Ctx::load(p)?;
    let key = args["plugin"].as_str().unwrap_or("").trim();
    let (name, mkt) = split_key(key);
    let sel = Selection::load(&ctx.account_dir)?;
    let hits: Vec<_> = sel
        .plugins
        .iter()
        .filter(|u| {
            let (n, m) = split_key(&u.id);
            n == name && (mkt.is_none() || m == mkt)
        })
        // レベルで出せないものは無いものとして扱う
        .filter(|u| {
            !matches!(
                usable(&ctx.catalog, u, ctx.level),
                Usable::LevelTooHigh { .. }
            )
        })
        .collect();
    let u = match hits.as_slice() {
        [] => {
            return Err(format!(
                "このアカウントは plugin「{key}」を使っていません（plugin_list で確かめてください）"
            ));
        }
        [one] => *one,
        _ => {
            return Err(format!(
                "「{key}」が複数あります。name@marketplace で指定してください"
            ));
        }
    };
    let reason = args["reason"].as_str().unwrap_or("").trim();
    let r = board
        .add_plugin_request(&NewPluginRequest {
            op: Some(PluginOp::Remove),
            plugin: u.id.clone(),
            target: String::new(),
            reason: reason.into(),
            source: String::new(),
            detail: format!(
                "### {} を外す\n\n- 理由: {}\n- 今の出す先: {}\n- 起動し直し: 動いている Main session からは起動し直すまで消えません（済んだ後に聞きます）。Epic Agent は次に起動するときから\n- 本体と台帳は残します（ほかのアカウントが使うことがあるため）\n",
                u.id,
                if reason.is_empty() { "（書かれていません）" } else { reason },
                u.to.label()
            ),
        })
        .map_err(e)?;
    Ok(format!(
        "人間に確認を出しました（{}: {} を外す）。設定の画面の「plugin」の欄で承認されたら [ccc] の知らせで伝えます。",
        r.label(),
        u.id
    ))
}

fn update_request(board: &Board, p: &Peers, args: &Value) -> Result<String, String> {
    let ctx = Ctx::load(p)?;
    let key = args["plugin"].as_str().unwrap_or("").trim();
    if key.is_empty() {
        return Err("plugin（名前）が要ります".into());
    }
    let reason = args["reason"].as_str().unwrap_or("").trim();
    if reason.is_empty() {
        return Err("reason（上げる理由。人間の確認に出します）が要ります".into());
    }
    match update::prepare(&ctx.root, &ctx.account_dir, ctx.level, key, reason)? {
        update::Prepared::None(why) => Ok(format!("確認は出していません。{why}")),
        update::Prepared::Request(n) => {
            let r = board.add_plugin_request(&n).map_err(e)?;
            Ok(format!(
                "人間に確認を出しました（{}: {}）。設定の画面の「plugin」の欄で差分を見て承認されたら、ccc2 が上げて [ccc] の知らせで伝えます（待たずに作業を続けてください）。人間には「設定 → plugin で確認してください」と伝えてください。",
                r.label(),
                r.title()
            ))
        }
    }
}

/// plugin の道具。対象外の名前なら None。
pub fn call(
    board: &Board,
    peers: &Peers,
    name: &str,
    args: &Value,
) -> Option<Result<String, String>> {
    let r = match name {
        "plugin_list" => plugin_list(board, peers),
        "plugin_search" => plugin_search(peers, args),
        "plugin_install_request" => install_request(board, peers, args),
        "plugin_remove_request" => remove_request(board, peers, args),
        "plugin_update_request" => update_request(board, peers, args),
        "plugin_request_withdraw" => (|| {
            let raw = args["request"].as_str().unwrap_or("");
            let id = parse_request_ref(raw).ok_or_else(|| format!("番号「{raw}」を読めません"))?;
            let r = board.withdraw_plugin_request(id).map_err(e)?;
            Ok(format!(
                "依頼 {}（{} を{}）を取り下げました。",
                r.label(),
                r.plugin,
                r.op.label()
            ))
        })(),
        _ => return None,
    };
    Some(r)
}

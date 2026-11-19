//! Main session の記憶の道具（決まりごと・短期の記憶。specs/ccc2/memory.md）。
//!
//! - 決まりごとは共通とアカウントの両方を一覧できる。書けるのはアカウントの決まりごとだけで、
//!   人間が承諾・指示したときだけ使う（共通は全アカウントの Main に見えるので、人間が画面で編集する）
//! - 短期の記憶は Main が自分で書き、終わったら自分で消す

use crate::tools::{arg_str, tool};
use ccc2_board::memory::{self, CommonRules};
use ccc2_board::{Board, MemoryItem};
use serde_json::{Value, json};
use std::path::Path;

pub fn instructions() -> &'static str {
    "記憶: あなたは起動し直すたびに新しい会話で始まります。続きに要ることは ccc2 の記憶に置きます（Claude Code の auto memory や CLAUDE_CONDUCT.md は使いません）。\
     決まりごと（長く守る約束）は rules で一覧できます。アカウントの決まりごとを足す・直す・消すのは、人間が承諾・指示したときだけです（自分の判断で書かない。決まりごとにしたほうがよさそうなことは、人間に提案して承諾を得ます）。アカウント共通の決まりごとは人間が ccc2 の画面で編集します（あなたからは書けません）。\
     「起動し直した後に X をする」のような、まだ終わっていない約束や作業の続きは memo で短期の記憶に書き、終わったら memo の remove で消してください。"
}

pub fn list() -> Vec<Value> {
    let s = |d: &str| json!({"type": "string", "description": d});
    vec![
        tool(
            "rules",
            "決まりごと（長く守る約束）を一覧する・足す・直す・消す。一覧はアカウント共通（c<番号>）とこのアカウント（a<番号>）の両方。\
             アカウント共通の決まりごとには渡す先（Main / Epic Agent / 両方）があり、人間が画面で選ぶ。あなたが守るのは渡す先が Main・両方のものと、このアカウントのもの（Epic Agent にだけ渡すものは Epic Agent への約束）。\
             足す・直す・消すのは、このアカウントの決まりごとだけで、人間が承諾・指示したときだけ使う（自分の判断で書かない。決まりごとにしたほうがよさそうなことは、まず人間に提案する）。\
             アカウント共通の決まりごとは全アカウントの Main session に見えるので、人間が ccc2 の画面で編集する（ここからは書けない）。\
             決まりごとは起動のときに渡され、人間が画面で変えたときは [ccc] の知らせで最新の一覧が届く。",
            json!({
                "action": {"type": "string", "enum": ["list", "add", "edit", "remove"], "description": "list（一覧）/ add（足す）/ edit（直す）/ remove（消す）"},
                "id": s("edit / remove のときの番号（例: a3）"),
                "text": s("add / edit のときの本文（1 件 1 つの約束。短く具体的に）"),
            }),
            &["action"],
        ),
        tool(
            "memo",
            "短期の記憶（まだ終わっていない約束・作業の続き。例: 「起動し直した後に X をする」）を一覧する・足す・直す・消す。\
             自分で書き、終わったら remove で消す。直すときは edit（消して足し直さない）。add・edit・remove の結果は変えた 1 件と件数だけで、一覧は list で見る。\
             残っているものは、起動し直したときに渡される。",
            json!({
                "action": {"type": "string", "enum": ["list", "add", "edit", "remove"], "description": "list（一覧）/ add（足す）/ edit（直す）/ remove（消す）"},
                "id": s("edit / remove のときの番号（例: m2）"),
                "text": s("add / edit のときの本文"),
            }),
            &["action"],
        ),
    ]
}

fn e(err: impl std::fmt::Display) -> String {
    err.to_string()
}

fn common(root: Option<&Path>) -> Result<Vec<MemoryItem>, String> {
    match root {
        Some(r) => CommonRules::read(&memory::common_rules_path(r)).map_err(e),
        None => Ok(vec![]),
    }
}

fn item_id(args: &Value, prefix: char) -> Result<i64, String> {
    let raw = match &args["id"] {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        _ => return Err("id が要ります".into()),
    };
    if prefix == 'a' && raw.trim().starts_with('c') {
        return Err("アカウント共通の決まりごとは、人間が ccc2 の画面で編集します（Main session からは書けません）".into());
    }
    memory::parse_item_ref(&raw, prefix).ok_or_else(|| format!("番号「{raw}」を読めません"))
}

/// Main session の記憶の道具。対象外の名前なら None。
pub fn call(
    board: &Board,
    root: Option<&Path>,
    name: &str,
    args: &Value,
) -> Option<Result<String, String>> {
    let r = match name {
        "rules" => (|| {
            let msg = match arg_str(args, "action")? {
                "list" => String::new(),
                "add" => {
                    let r = board.add_rule(arg_str(args, "text")?).map_err(e)?;
                    format!("決まりごと a{} を足しました。\n", r.id)
                }
                "edit" => {
                    let id = item_id(args, 'a')?;
                    board.edit_rule(id, arg_str(args, "text")?).map_err(e)?;
                    format!("決まりごと a{id} を直しました。\n")
                }
                "remove" => {
                    let id = item_id(args, 'a')?;
                    board.remove_rule(id).map_err(e)?;
                    format!("決まりごと a{id} を消しました。\n")
                }
                other => {
                    return Err(format!(
                        "action は list / add / edit / remove のどれかです（{other}）"
                    ));
                }
            };
            let common = common(root)?;
            let mine = board.list_rules().map_err(e)?;
            if !msg.is_empty() {
                // 自分で変えた分は、起動中の Main への知らせを送らない（ccc2 がこの指紋と比べる）
                let fp = memory::rules_fingerprint(&common, &mine);
                board
                    .set_meta(memory::RULES_ACK_KEY, &fp.to_string())
                    .map_err(e)?;
            }
            Ok(format!(
                "{msg}## 決まりごと\n{}",
                memory::format_rules(&common, &mine, memory::RulesView::List)
            ))
        })(),
        "memo" => (|| {
            // add・edit・remove は変えた 1 件と件数だけ返す（一覧は list）
            let msg = match arg_str(args, "action")? {
                "list" => {
                    return Ok(format!(
                        "## 短期の記憶\n{}",
                        memory::format_memos(&board.list_memos().map_err(e)?)
                    ));
                }
                "add" => {
                    let m = board.add_memo(arg_str(args, "text")?).map_err(e)?;
                    format!("短期の記憶 m{} を足しました: {}", m.id, m.text)
                }
                "edit" => {
                    let id = item_id(args, 'm')?;
                    let m = board.edit_memo(id, arg_str(args, "text")?).map_err(e)?;
                    format!("短期の記憶 m{id} を直しました: {}", m.text)
                }
                "remove" => {
                    let id = item_id(args, 'm')?;
                    board.remove_memo(id).map_err(e)?;
                    format!("短期の記憶 m{id} を消しました。")
                }
                other => {
                    return Err(format!(
                        "action は list / add / edit / remove のどれかです（{other}）"
                    ));
                }
            };
            Ok(format!(
                "{msg}（短期の記憶は今 {} 件。一覧は memo の list で）",
                board.list_memos().map_err(e)?.len()
            ))
        })(),
        _ => return None,
    };
    Some(r)
}

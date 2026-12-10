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

pub fn list() -> Vec<Value> {
    let s = |d: &str| json!({"type": "string", "description": d});
    vec![
        tool(
            "rules",
            "決まりごと（長く守る約束）を一覧する・足す・直す・消す。一覧はアカウント共通（c<番号>）とこのアカウント（a<番号>）の両方。\
             アカウント共通の決まりごとには渡す先（Main / Epic Agent / 両方）があり、人間が画面で選ぶ。あなたが守るのは渡す先が Main・両方のものと、このアカウントのもの（Epic Agent にだけ渡すものは Epic Agent への約束）。\
             このアカウントの決まりごとの渡す先は main（Main session だけ。既定）か all（すべて: Main・Epic Agent とそのサブエージェントが読むファイルに書き出す）。\
             足す・直す・消すのは、このアカウントの決まりごとだけで、人間が承諾・指示したときだけ使う（自分の判断で書かない。決まりごとにしたほうがよさそうなことは、まず人間に提案する）。\
             アカウント共通の決まりごとは全アカウントの Main session に見えるので、人間が ccc2 の画面で編集する（ここからは書けない）。\
             決まりごとは起動のときに渡され、人間が画面で変えたときは [ccc] の知らせで最新の一覧が届く。",
            json!({
                "action": {"type": "string", "enum": ["list", "add", "edit", "remove"], "description": "list（一覧）/ add（足す）/ edit（直す）/ remove（消す）"},
                "id": s("edit / remove のときの番号（例: a3）"),
                "text": s("add / edit のときの本文（1 件 1 つの約束。短く具体的に）"),
                "target": {"type": "string", "enum": ["main", "all"], "description": "add / edit のときの渡す先（main: Main session だけ。add の既定 / all: すべて〔サブエージェントにも。次に起動するエージェントから〕）。edit で省くと変えない"},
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

/// rules の `target`（main / all。無ければ None）。
fn rule_target(args: &Value) -> Result<Option<memory::RuleTarget>, String> {
    match args.get("target").and_then(Value::as_str) {
        None => Ok(None),
        Some("main") => Ok(Some(memory::RuleTarget::Main)),
        Some("all") => Ok(Some(memory::RuleTarget::All)),
        Some(o) => Err(format!("target は main か all です（{o}）")),
    }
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
                    let target = rule_target(args)?.unwrap_or(memory::RuleTarget::Main);
                    let r = board
                        .add_rule_to(arg_str(args, "text")?, target)
                        .map_err(e)?;
                    format!("決まりごと a{} を足しました。\n", r.id)
                }
                "edit" => {
                    let id = item_id(args, 'a')?;
                    // 本文か渡す先のどちらかがあればよい
                    if args.get("text").and_then(Value::as_str).is_some() {
                        board.edit_rule(id, arg_str(args, "text")?).map_err(e)?;
                    }
                    match rule_target(args)? {
                        Some(t) => {
                            board.set_rule_target(id, t).map_err(e)?;
                        }
                        None if args.get("text").and_then(Value::as_str).is_none() => {
                            return Err("edit には text か target が要ります".to_string());
                        }
                        None => {}
                    }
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

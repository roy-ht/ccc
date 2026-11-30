//! Main session が人間に出す質問のフォームの道具（docs/ccc2-forms.md）。Main session だけに出す。
//!
//! 道具は答えを待たずに戻り、人間の答えは ccc2 が [ccc] の知らせで Main session に届ける（ccc2_board::form）。

use crate::tools::{arg_i64, tool};
use ccc2_board::form::parse_form_ref;
use ccc2_board::{Board, FormSpec};
use serde_json::{Value, json};

pub fn list() -> Vec<Value> {
    let s = |d: &str| json!({"type": "string", "description": d});
    let option = json!({
        "type": "object",
        "properties": {
            "value": s("値（省くと label と同じ）"),
            "label": s("選択肢の名前"),
            "description": s("短い説明（任意）"),
            "preview": s("見本（Markdown・コード・図。任意。押すと開く）"),
        },
        "required": ["label"],
    });
    let question = json!({
        "type": "object",
        "properties": {
            "id": s("質問の id（省くと q1, q2, …。フォームの中で重ならないこと）"),
            "kind": {"type": "string", "enum": ["choice", "multi", "yesno", "table", "text", "number"],
                     "description": "choice（1 つ選ぶ）/ multi（複数選ぶ）/ yesno（はい・いいえ）/ table（行ごとに列の 1 つを選ぶ表）/ text（短い文）/ number（数値）"},
            "label": s("質問の文"),
            "detail": s("補足（Markdown。任意）"),
            "reason": s("推しの理由・根拠（Markdown。画面では折りたたみに入る）"),
            "options": {"type": "array", "items": option, "description": "choice・multi の選択肢（1〜50 件）"},
            "columns": {"type": "array", "items": {"type": "string"}, "description": "table の列（各行で選ぶもの。2〜6 個。例: [\"消す\", \"残す\"]）"},
            "rows": {"type": "array", "items": {"type": "object", "properties": {"id": s("行の id（省くと r1, r2, …）"), "label": s("行の名前"), "detail": s("補足（任意）")}, "required": ["label"]},
                     "description": "table の行（1〜50 件）"},
            "min": {"type": "number", "description": "number の下限（任意）"},
            "max": {"type": "number", "description": "number の上限（任意）"},
            "recommended": {"description": "推し（最初から選んだ状態になる）。choice: 選択肢の value（必須）/ multi: value の配列 / yesno: \"yes\" か \"no\"（必須）/ table: {行の id: 列の名前}（全行。全行同じなら列の名前 1 つ。必須）/ text: 最初の文 / number: 最初の数"},
        },
        "required": ["kind", "label"],
    });
    vec![
        tool(
            "form",
            "人間に質問のフォームを出す（Main session の会話の中の、今の位置に出る）。答えを待たずにすぐ戻り、フォームの番号（F<n>）を返す。\
             人間が答えると、どの質問に何を選んだか・まとまりごとの意見が [ccc] の知らせで届く（待つ間はほかの作業を続ける）。\
             複数の判断はまとめて 1 枚にし、どの質問にも推し（recommended）と理由（reason）を付ける。どの質問にも「保留」と、まとまりごとの自由欄は ccc2 が付ける。\
             見出しで区切るときは sections、区切らないときは questions を書く（片方だけ）。質問は全部で 20 件まで。",
            json!({
                "title": s("フォームの題（何についての判断か。Epic があれば番号も）"),
                "intro": s("フォーム全体の説明（Markdown。任意）"),
                "epic_id": {"type": "integer", "description": "関係する Epic（任意。答えをその Epic のやり取りにも残す）"},
                "project": s("話題の Project の名前（任意。会話の札になり、人間はその Project で絞り込んだ会話でも見る。省くと epic_id の Epic の Project、それも無ければ今の入力の札の Project）"),
                "questions": {"type": "array", "items": question, "description": "質問の並び（見出しで区切らないとき）"},
                "sections": {"type": "array", "items": {"type": "object", "properties": {
                    "title": s("見出し"),
                    "questions": {"type": "array", "items": question},
                }, "required": ["title", "questions"]}, "description": "見出しで区切ったまとまりの並び（自由欄はまとまりごとに 1 つ）"},
            }),
            &["title"],
        ),
        tool(
            "form_withdraw",
            "答える前のフォームを取り下げる（もう要らなくなったとき。人間の画面の答え待ちから消え、答えられなくなる）。",
            json!({"form": s("フォームの番号（例: F3）")}),
            &["form"],
        ),
    ]
}

fn e(err: impl std::fmt::Display) -> String {
    err.to_string()
}

/// フォームの話題の Project: 引数の project、epic_id の Epic の Project、今の入力の札の順。
fn form_project(
    board: &Board,
    args: &Value,
    epic_id: Option<i64>,
) -> Result<Option<String>, String> {
    if let Some(name) = args["project"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return crate::tools::find_project_pub(board, name).map(|p| Some(p.name));
    }
    if let Some(p) = epic_id.and_then(|id| board.epic_project_name(id)) {
        return Ok(Some(p));
    }
    Ok(board.main_turn_project())
}

/// フォームの道具。対象外の名前なら None。
pub fn call(board: &Board, name: &str, args: &Value) -> Option<Result<String, String>> {
    let r = match name {
        "form" => (|| {
            let mut spec = FormSpec::parse(args)?;
            let epic_id = match &args["epic_id"] {
                Value::Null => None,
                _ => Some(arg_i64(args, "epic_id")?),
            };
            spec.project = form_project(board, args, epic_id)?;
            let f = board.add_form(epic_id, &spec).map_err(e)?;
            Ok(format!(
                "フォーム {}「{}」を出しました（質問 {} 件）。答えは [ccc] の知らせで届きます（待たずに作業を続けてください）。",
                f.label(),
                f.spec.title,
                f.spec.question_count()
            ))
        })(),
        "form_withdraw" => (|| {
            let raw = match &args["form"] {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                _ => return Err("form（フォームの番号。例: F3）が要ります".into()),
            };
            let id = parse_form_ref(&raw).ok_or_else(|| format!("番号「{raw}」を読めません"))?;
            let f = board.withdraw_form(id).map_err(e)?;
            Ok(format!(
                "フォーム {}「{}」を取り下げました。",
                f.label(),
                f.spec.title
            ))
        })(),
        _ => return None,
    };
    Some(r)
}

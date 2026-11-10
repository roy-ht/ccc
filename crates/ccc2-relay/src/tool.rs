//! 道具の呼び出し（tool_use）の入力から、人間に答えてもらうときに画面へ出す中身だけを取り出す。
//!
//! - AskUserQuestion: 質問・見出し・選択肢（名前と説明）・複数選択か
//! - そのほかの道具: 権限の確認で何を対象にしているか（コマンド・ファイル・URL など）を短くしたもの
//!
//! 入力の全体（書き込むファイルの中身など）は配らない。

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 対象の文字列の上限（文字数）。長いコマンドなどは切って末尾に「…」を付ける。
const MAX_TARGET: usize = 2000;
/// 説明の上限（文字数）。
const MAX_DESCRIPTION: usize = 500;

/// 道具の呼び出し 1 つから取り出した中身。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ToolDetail {
    /// AskUserQuestion の質問（入力の順のまま）
    Questions { questions: Vec<Question> },
    /// 権限の確認の対象（コマンド・ファイルなど）と、claude が付けた説明
    Target {
        target: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        description: String,
    },
}

/// AskUserQuestion の質問 1 つ。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Question {
    pub question: String,
    #[serde(default)]
    pub header: String,
    #[serde(default)]
    pub options: Vec<Choice>,
    #[serde(default)]
    pub multi_select: bool,
}

/// 選択肢 1 つ。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Choice {
    pub label: String,
    #[serde(default)]
    pub description: String,
    /// 見本（preview）が付いているか（付いていると画面の作りが変わる。中身は配らない）
    #[serde(default)]
    pub preview: bool,
}

/// 人間に質問する道具の名前。
pub const ASK_USER_QUESTION: &str = "AskUserQuestion";

/// 道具の名前と入力から、画面に出す中身を取り出す。
pub fn detail(name: &str, input: &Value) -> ToolDetail {
    if name == ASK_USER_QUESTION
        && let Some(questions) = questions(input)
    {
        return ToolDetail::Questions { questions };
    }
    let s = |k: &str| input.get(k).and_then(Value::as_str).map(str::to_string);
    let target = match name {
        "Bash" => s("command"),
        "Edit" | "MultiEdit" | "Write" | "Read" => s("file_path"),
        "NotebookEdit" => s("notebook_path"),
        "WebFetch" => s("url"),
        "WebSearch" => s("query"),
        "Glob" | "Grep" => s("pattern").map(|p| match s("path") {
            Some(d) => format!("{p}（{d}）"),
            None => p,
        }),
        "Skill" => s("skill"),
        _ => None,
    }
    // 知らない道具（MCP など）は入力を 1 行の JSON にして見せる
    .unwrap_or_else(|| serde_json::to_string(input).unwrap_or_default());
    let description = s("description").unwrap_or_default();
    ToolDetail::Target {
        target: cut(&target, MAX_TARGET),
        description: cut(&description, MAX_DESCRIPTION),
    }
}

/// AskUserQuestion の入力から質問を読む（形が違えば None）。
fn questions(input: &Value) -> Option<Vec<Question>> {
    let s = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    input
        .get("questions")?
        .as_array()?
        .iter()
        .map(|q| {
            Some(Question {
                question: s(q, "question")?,
                header: s(q, "header").unwrap_or_default(),
                options: q
                    .get("options")?
                    .as_array()?
                    .iter()
                    .map(|o| {
                        Some(Choice {
                            label: s(o, "label")?,
                            description: s(o, "description").unwrap_or_default(),
                            preview: o
                                .get("preview")
                                .is_some_and(|p| !p.is_null() && p.as_str() != Some("")),
                        })
                    })
                    .collect::<Option<Vec<_>>>()?,
                multi_select: q
                    .get("multiSelect")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            })
        })
        .collect()
}

fn cut(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.to_string();
    }
    let mut t: String = s.chars().take(n).collect();
    t.push('…');
    t
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn questions_keep_their_order_and_fields() {
        let input = json!({"questions": [
            {"question": "どれ?", "header": "方式", "multiSelect": false,
             "options": [{"label": "A", "description": "a の説明"}, {"label": "B", "preview": "```x```"}]},
            {"question": "どれとどれ?", "header": "機能", "multiSelect": true,
             "options": [{"label": "X"}, {"label": "Y"}]}
        ]});
        let ToolDetail::Questions { questions } = detail(ASK_USER_QUESTION, &input) else {
            panic!("質問として読めない");
        };
        assert_eq!(questions.len(), 2);
        assert_eq!(questions[0].options[0].description, "a の説明");
        assert_eq!(questions[0].options[1].description, "");
        assert!(!questions[0].options[0].preview && questions[0].options[1].preview);
        assert!(!questions[0].multi_select && questions[1].multi_select);
        assert_eq!(questions[1].header, "機能");
    }

    #[test]
    fn other_tools_show_only_their_target() {
        let d = detail(
            "Bash",
            &json!({"command": "cargo test", "description": "テストを回す"}),
        );
        assert_eq!(
            d,
            ToolDetail::Target {
                target: "cargo test".into(),
                description: "テストを回す".into()
            }
        );
        // 書き込む中身は配らない
        let d = detail(
            "Write",
            &json!({"file_path": "/tmp/a.txt", "content": "ひみつ"}),
        );
        assert_eq!(
            d,
            ToolDetail::Target {
                target: "/tmp/a.txt".into(),
                description: String::new()
            }
        );
        let d = detail("mcp__x__y", &json!({"a": 1}));
        assert_eq!(
            d,
            ToolDetail::Target {
                target: "{\"a\":1}".into(),
                description: String::new()
            }
        );
    }

    #[test]
    fn broken_questions_fall_back_and_long_targets_are_cut() {
        let d = detail(ASK_USER_QUESTION, &json!({"questions": "?"}));
        assert!(matches!(d, ToolDetail::Target { .. }));
        let long = "x".repeat(MAX_TARGET + 10);
        let ToolDetail::Target { target, .. } = detail("Bash", &json!({ "command": long })) else {
            panic!()
        };
        assert_eq!(target.chars().count(), MAX_TARGET + 1);
        assert!(target.ends_with('…'));
    }
}

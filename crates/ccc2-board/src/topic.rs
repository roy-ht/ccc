//! 会話の応答の話題（Main session の会話欄で、claude の応答の見出しに出す Project と Epic のラベル）。
//!
//! 材料は会話の記録（transcript）にある ccc2 の道具の引数と結果だけ（取り込むときに `ToolTopic` として
//! chat.db に残すので、起動し直しても同じラベルになる）。claude に渡す中身には関わらない。
//!
//! - 1 つのターンは、人間か ccc2（`[ccc]`）の入力から、次の入力の前まで
//! - Epic: そのターンの道具の引数・結果に出た Epic の番号（epic_id・epic_ids、epic_create の結果の番号）と、
//!   ターンの始まりが [ccc] の知らせなら、その知らせにある「Epic #N」
//! - Project: そのターンの終わりの時点の Main session の対象（project_focus・project_create・epic_create の
//!   Project、epic_id で触った Epic の Project で変わる。道具の働き（tools/main.rs の focus_epic）に合わせる）。
//!   対象が無ければ、ターンの最初の Epic の Project
//! - 材料（Project か Epic が出た道具、Epic のある知らせ）の無いターン（雑談など）にはラベルを出さない

use crate::chat::{ChatMessage, ChatRole};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

/// 1 つの道具の呼び出し（か結果）から取り出した話題の材料。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolTopic {
    /// 道具が対象にした Project の名前（これで Main session の対象が変わる）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// 道具が触った Epic の番号
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub epics: Vec<i64>,
}

impl ToolTopic {
    pub fn is_empty(&self) -> bool {
        self.project.is_none() && self.epics.is_empty()
    }

    /// chat.db に残す形（空なら空の文字列）。
    pub(crate) fn to_db(&self) -> String {
        if self.is_empty() {
            String::new()
        } else {
            serde_json::to_string(self).unwrap_or_default()
        }
    }

    pub(crate) fn from_db(s: &str) -> Option<ToolTopic> {
        serde_json::from_str::<ToolTopic>(s)
            .ok()
            .filter(|t| !t.is_empty())
    }
}

/// claude の応答に付けるラベル。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReplyTopic {
    pub project: Option<String>,
    pub epics: Vec<i64>,
}

const CCC2_TOOL: &str = "mcp__ccc2__";

/// ccc2 の道具の呼び出し（名前と引数）から、話題の材料を取り出す。ccc2 の道具でなければ None。
/// ほかのアカウントの番号を扱う連携の道具（peer_・link_）は Epic の番号を見ない。
pub(crate) fn from_tool_use(name: &str, input: &Value) -> Option<ToolTopic> {
    let tool = name.strip_prefix(CCC2_TOOL)?;
    if tool.starts_with("peer_") || tool.starts_with("link_") {
        return None;
    }
    let s = |k: &str| {
        input[k]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let project = match tool {
        "project_focus" | "epic_create" => s("project"),
        "project_create" => s("name"),
        _ => None,
    };
    let num = |v: &Value| v.as_i64().or_else(|| v.as_str()?.trim().parse().ok());
    let mut epics: Vec<i64> = num(&input["epic_id"]).into_iter().collect();
    if let Value::Array(a) = &input["epic_ids"] {
        epics.extend(a.iter().filter_map(num));
    }
    let t = ToolTopic { project, epics };
    (!t.is_empty()).then_some(t)
}

/// 道具の結果の文から、話題の材料を取り出す（epic_create の「web の Epic #12 を作成しました」と、
/// project_create の「Project「web」（…）を作りました」）。
pub(crate) fn from_tool_result(text: &str) -> Option<ToolTopic> {
    let first = text.trim_start().lines().next().unwrap_or("");
    if let Some(i) = first.find(" の Epic #") {
        let name = &first[..i];
        let rest = &first[i + " の Epic #".len()..];
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if !name.is_empty()
            && !name.contains(char::is_whitespace)
            && !digits.is_empty()
            && rest[digits.len()..].starts_with(" を作成しました")
        {
            return Some(ToolTopic {
                project: Some(name.to_string()),
                epics: vec![digits.parse().ok()?],
            });
        }
    }
    let rest = first.strip_prefix("Project「")?;
    let (name, rest) = rest.split_once('」')?;
    (rest.starts_with('（') && rest.contains("）を作りました")).then(|| ToolTopic {
        project: Some(name.to_string()),
        epics: vec![],
    })
}

/// [ccc] の知らせにある Epic の番号（「Epic #N」の形だけ。Change・Bundle・相談の番号は見ない）。
pub fn epics_in_notice(text: &str) -> Vec<i64> {
    let mut out = vec![];
    let mut rest = text;
    while let Some(i) = rest.find("Epic #") {
        rest = &rest[i + "Epic #".len()..];
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if let Ok(n) = digits.parse::<i64>()
            && !out.contains(&n)
        {
            out.push(n);
        }
    }
    out
}

/// 会話の claude の応答ごとのラベル（応答の id → ラベル）。ラベルの無い応答は入れない。
/// `focus`: 並びの最初の時点の Main session の対象。`epic_project`: Epic の番号からその Project の名前。
pub fn reply_topics(
    msgs: &[ChatMessage],
    mut focus: Option<String>,
    epic_project: &dyn Fn(i64) -> Option<String>,
) -> HashMap<i64, ReplyTopic> {
    let mut out = HashMap::new();
    let mut replies: Vec<i64> = vec![];
    let mut epics: Vec<i64> = vec![];
    let mut material = false;
    let mut end_turn = |replies: &mut Vec<i64>,
                        epics: &mut Vec<i64>,
                        material: &mut bool,
                        focus: &Option<String>| {
        if *material && !replies.is_empty() {
            let project = focus
                .clone()
                .or_else(|| epics.iter().find_map(|n| epic_project(*n)));
            for id in replies.iter() {
                out.insert(
                    *id,
                    ReplyTopic {
                        project: project.clone(),
                        epics: epics.clone(),
                    },
                );
            }
        }
        replies.clear();
        epics.clear();
        *material = false;
    };
    for m in msgs {
        match m.role {
            ChatRole::Human | ChatRole::Ccc => {
                end_turn(&mut replies, &mut epics, &mut material, &focus);
                if m.role == ChatRole::Ccc {
                    epics = epics_in_notice(&m.text);
                    material = !epics.is_empty();
                }
            }
            ChatRole::Assistant => replies.push(m.id),
            ChatRole::Tool => {
                if let Some(t) = &m.topic {
                    apply(&mut focus, t, epic_project);
                    for n in &t.epics {
                        if !epics.contains(n) {
                            epics.push(*n);
                        }
                    }
                    material = true;
                }
            }
            ChatRole::System(_) => {}
        }
    }
    end_turn(&mut replies, &mut epics, &mut material, &focus);
    out
}

/// 道具の材料で、Main session の対象を進める。
pub fn apply(
    focus: &mut Option<String>,
    t: &ToolTopic,
    epic_project: &dyn Fn(i64) -> Option<String>,
) {
    if let Some(p) = &t.project {
        *focus = Some(p.clone());
    } else if let Some(p) = t.epics.first().and_then(|n| epic_project(*n)) {
        *focus = Some(p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn msg(id: i64, role: ChatRole, text: &str, topic: Option<ToolTopic>) -> ChatMessage {
        ChatMessage {
            id,
            agent: "main".into(),
            epic_id: None,
            role,
            text: text.into(),
            created_at: id,
            topic,
        }
    }

    fn epics(v: &[i64]) -> Option<ToolTopic> {
        Some(ToolTopic {
            project: None,
            epics: v.to_vec(),
        })
    }

    fn project(p: &str) -> Option<ToolTopic> {
        Some(ToolTopic {
            project: Some(p.into()),
            epics: vec![],
        })
    }

    #[test]
    fn tool_use_and_result_give_material() {
        let t = |n: &str, i: Value| from_tool_use(n, &i);
        assert_eq!(
            t("mcp__ccc2__project_focus", json!({"project":"ccc"})),
            project("ccc")
        );
        assert_eq!(
            t(
                "mcp__ccc2__project_create",
                json!({"name":"web","dir":"/x"})
            ),
            project("web")
        );
        assert_eq!(
            t("mcp__ccc2__epic_get", json!({"epic_id": 88})),
            epics(&[88])
        );
        assert_eq!(
            t("mcp__ccc2__epic_close", json!({"epic_id": "87"})),
            epics(&[87])
        );
        assert_eq!(
            t(
                "mcp__ccc2__bundle_propose",
                json!({"epic_ids":[87, 88],"title":"x"})
            ),
            epics(&[87, 88])
        );
        assert_eq!(
            t(
                "mcp__ccc2__epic_create",
                json!({"project":"ccc","title":"t"})
            ),
            project("ccc")
        );
        // 材料の無い道具・ccc2 でない道具・ほかのアカウントの番号
        assert_eq!(t("mcp__ccc2__board_overview", json!({})), None);
        assert_eq!(t("Bash", json!({"epic_id": 3})), None);
        assert_eq!(t("mcp__ccc2__peer_epic", json!({"epic_id": 3})), None);

        assert_eq!(
            from_tool_result("ccc の Epic #89 を作成しました。ccc2 が Epic Agent を起動します。"),
            Some(ToolTopic {
                project: Some("ccc".into()),
                epics: vec![89]
            })
        );
        assert_eq!(
            from_tool_result("Project「web」（/src/web）を作りました。画面の一覧に…"),
            project("web")
        );
        assert_eq!(from_tool_result("Epic #3 を閉じました"), None);
        assert_eq!(from_tool_result("SECRET=1"), None);
        assert_eq!(
            epics_in_notice("- ccc の Epic #87「x」の完了。Change #77・Epic #88・Epic #87"),
            vec![87, 88]
        );
        // chat.db に残す形
        let tt = epics(&[1]).unwrap();
        assert_eq!(ToolTopic::from_db(&tt.to_db()), Some(tt));
        assert_eq!(ToolTopic::default().to_db(), "");
        assert_eq!(ToolTopic::from_db(""), None);
    }

    #[test]
    fn replies_get_the_turns_project_and_epics() {
        let ep = |n: i64| match n {
            87 | 88 => Some("ccc".to_string()),
            5 => Some("web".to_string()),
            _ => None,
        };
        let msgs = vec![
            // 1: 雑談（材料なし）
            msg(1, ChatRole::Human, "こんにちは", None),
            msg(2, ChatRole::Assistant, "こんにちは", None),
            // 2: 書いてから道具を使う（ターンの終わりの対象と、出た Epic を全部の応答に）
            msg(3, ChatRole::Human, "#88 を見て", None),
            msg(4, ChatRole::Assistant, "見ます", None),
            msg(5, ChatRole::Tool, "mcp__ccc2__epic_get", epics(&[88])),
            msg(6, ChatRole::Tool, "mcp__ccc2__epic_get", epics(&[87])),
            msg(7, ChatRole::Assistant, "どちらも順調", None),
            // 3: 道具は使わず、前のターンの対象のまま → 材料が無いので出さない
            msg(8, ChatRole::Human, "ありがとう", None),
            msg(9, ChatRole::Assistant, "どういたしまして", None),
            // 4: [ccc] の知らせへの応答は、知らせの Epic を含む
            msg(
                10,
                ChatRole::Ccc,
                "[ccc] Task Board からの知らせ（1 件）\n- web の Epic #5 の完了の報告",
                None,
            ),
            msg(11, ChatRole::Assistant, "確かめます", None),
            // 5: project_focus で対象が変わる（Epic なし）
            msg(12, ChatRole::Human, "infra を見て", None),
            msg(
                13,
                ChatRole::Tool,
                "mcp__ccc2__project_focus",
                project("infra"),
            ),
            msg(14, ChatRole::Assistant, "infra を対象にしました", None),
            // 6: ccc2 でない道具だけ
            msg(15, ChatRole::Human, "ls して", None),
            msg(16, ChatRole::Tool, "Bash", None),
            msg(17, ChatRole::Assistant, "結果です", None),
        ];
        let got = reply_topics(&msgs, Some("ccc".into()), &ep);
        let r = |p: &str, e: &[i64]| ReplyTopic {
            project: Some(p.into()),
            epics: e.to_vec(),
        };
        assert_eq!(got.get(&2), None);
        assert_eq!(got.get(&4), Some(&r("ccc", &[88, 87])));
        assert_eq!(got.get(&7), Some(&r("ccc", &[88, 87])));
        assert_eq!(got.get(&9), None);
        // 知らせは対象を変えない（対象は ccc のまま。知らせの Epic は並べる）
        assert_eq!(got.get(&11), Some(&r("ccc", &[5])));
        assert_eq!(got.get(&14), Some(&r("infra", &[])));
        assert_eq!(got.get(&17), None);
        // 対象が無ければ、Epic の Project
        let got = reply_topics(&msgs[2..7], None, &ep);
        assert_eq!(got.get(&7), Some(&r("ccc", &[88, 87])));
        let got = reply_topics(&msgs[9..11], None, &ep);
        assert_eq!(got.get(&11), Some(&r("web", &[5])));
    }
}

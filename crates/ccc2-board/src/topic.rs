//! 会話の話題の札（Main session の会話欄で、発言に出す Project と Epic のラベル。チップでの絞り込みにも使う。
//! specs/ccc2/threads.md）。
//!
//! 材料は会話の記録（transcript）にある入力の頭の札（`[Project: web]`）と、ccc2 の道具の引数と結果だけ
//! （取り込むときに `ToolTopic` として chat.db に残すので、起動し直しても同じラベルになる）。
//!
//! - 1 つのターンは、人間か ccc2（`[ccc]`）の入力から、次の入力の前まで。ターンの発言（入力・返事・道具・システム）は同じ札
//! - 入力の頭に札があれば、そのターンの Project はそれ（ccc2 がフィルタ中の人間の入力と Project ごとの知らせに付ける）。
//!   道具で Epic を触っても Project は変えない（Epic の番号は並べる）
//! - 札の無い [ccc] の知らせは、知らせにある最初の「Epic #N」の Project
//! - どちらも無ければ: そのターンの終わりの時点の Main session の対象（project_focus・project_create・epic_create の
//!   Project、epic_id で触った Epic の Project で変わる。道具の働き（tools/main.rs の focus_epic）に合わせる）。
//!   対象が無ければ、ターンの最初の Epic の Project
//! - 材料（札・Project か Epic が出た道具・Epic のある知らせ）の無いターン（雑談など）には札を付けない（「その他」）
//! - thread_post で別の Project に書いた発言は、ターンに関わらずその Project の札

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

/// 入力の頭の札（`[Project: web]`）の始まり。
const TAG_HEAD: &str = "[Project: ";

/// 入力の頭に付ける札。
pub fn tag(project: &str) -> String {
    format!("{TAG_HEAD}{project}]")
}

/// 文の先頭のスラッシュコマンド（`/名前` か `/plugin:名前` と、その後ろの空白まで）の長さ。無ければ None。
/// claude は先頭の `/名前` だけを skill・コマンドとして呼ぶので、札はこの後ろに置く（Epic #272）。
pub fn slash_head(text: &str) -> Option<usize> {
    let rest = text.strip_prefix('/')?;
    let n = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':' | '.')))
        .unwrap_or(rest.len());
    if n == 0 {
        return None;
    }
    let after = &rest[n..];
    if !(after.is_empty() || after.starts_with(char::is_whitespace)) {
        return None; // `/usr/bin` などのパス
    }
    let spaces = after.len() - after.trim_start_matches([' ', '\t']).len();
    Some(1 + n + spaces)
}

/// 送る文の頭に `head` を付ける。先頭がスラッシュコマンドならその後ろに付ける（`/名前 {head} 本文`）。
/// claude は先頭の `/名前` だけを skill・コマンドとして呼ぶため（Epic #272）。`head` の後ろの空白は呼び出し側で決める。
pub fn prefix_after_slash(head: &str, text: &str) -> String {
    match slash_head(text) {
        Some(n) => {
            let cmd = text[..n].trim_end();
            format!("{cmd} {head}{}", &text[n..])
        }
        None => format!("{head}{text}"),
    }
}

/// 送る文に札を付ける。ふつうは頭に、先頭がスラッシュコマンドならその後ろに付ける（`/名前 [Project: web] 本文`）。
pub fn with_tag(project: &str, text: &str) -> String {
    let s = prefix_after_slash(&format!("{} ", tag(project)), text);
    if s.ends_with(' ') {
        s.trim_end().to_string()
    } else {
        s
    }
}

/// 入力の頭の札の Project の名前（`[ccc]` の後ろ・貼り付けの包みの中・先頭のスラッシュコマンドの後ろも見る）。札が無ければ None。
pub fn input_tag(text: &str) -> Option<&str> {
    let (_, name, _) = split_tag(text)?;
    Some(name)
}

/// 画面に出すための、入力の頭の札を外した文（札が無ければそのまま）。
pub fn strip_tag(text: &str) -> String {
    match split_tag(text) {
        Some((before, _, after)) => format!("{before}{after}"),
        None => text.to_string(),
    }
}

/// 札の前・名前・札の後ろ。
fn split_tag(text: &str) -> Option<(&str, &str, &str)> {
    let body = crate::chat::unwrap_pasted(text).unwrap_or(text);
    let lead = body.len() - body.trim_start().len();
    let mut start = lead;
    if body[start..].starts_with("[ccc]") {
        let after = &body[start + "[ccc]".len()..];
        start = body.len() - after.trim_start().len();
    }
    // 先頭のスラッシュコマンドの後ろの札（`/名前 [Project: web] 本文`。with_tag）
    if !body[start..].starts_with(TAG_HEAD)
        && let Some(n) = slash_head(&body[start..])
    {
        start += n;
    }
    let rest = body[start..].strip_prefix(TAG_HEAD)?;
    let end = rest.find(']')?;
    let name = rest[..end].trim();
    if name.is_empty() || name.contains('\n') {
        return None;
    }
    let tail = rest[end + 1..]
        .strip_prefix(' ')
        .unwrap_or(&rest[end + 1..]);
    let before = &body[..start];
    Some((before, name, tail))
}

/// thread_post の呼び出しなら、書く先の Project と本文。
pub(crate) fn thread_post(name: &str, input: &Value) -> Option<(String, String)> {
    if name.strip_prefix(CCC2_TOOL)? != "thread_post" {
        return None;
    }
    let project = input["project"].as_str()?.trim();
    let text = input["text"].as_str()?.trim();
    (!project.is_empty() && !text.is_empty()).then(|| (project.to_string(), text.to_string()))
}

/// 会話の発言ごとの札（発言の id → 札）。札の無い発言は入れない（「その他」）。
/// `focus`: 並びの最初の時点の Main session の対象。`epic_project`: Epic の番号からその Project の名前。
pub fn message_topics(
    msgs: &[ChatMessage],
    mut focus: Option<String>,
    epic_project: &dyn Fn(i64) -> Option<String>,
) -> HashMap<i64, ReplyTopic> {
    #[derive(Default)]
    struct Turn {
        members: Vec<i64>,
        epics: Vec<i64>,
        material: bool,
        /// 入力の札（か、札の無い知らせの Epic の Project）。道具で変えない
        fixed: Option<String>,
    }
    let mut out = HashMap::new();
    let mut turn = Turn::default();
    let end_turn = |turn: &mut Turn, focus: &Option<String>, out: &mut HashMap<i64, ReplyTopic>| {
        let t = std::mem::take(turn);
        if !t.material {
            return;
        }
        let project = t
            .fixed
            .or_else(|| focus.clone())
            .or_else(|| t.epics.iter().find_map(|n| epic_project(*n)));
        for id in t.members {
            out.insert(
                id,
                ReplyTopic {
                    project: project.clone(),
                    epics: t.epics.clone(),
                },
            );
        }
    };
    for m in msgs {
        match m.role {
            ChatRole::Human | ChatRole::Ccc => {
                end_turn(&mut turn, &focus, &mut out);
                turn.members.push(m.id);
                turn.fixed = input_tag(&m.text).map(str::to_string);
                if m.role == ChatRole::Ccc {
                    turn.epics = epics_in_notice(&m.text);
                    if turn.fixed.is_none() {
                        turn.fixed = turn.epics.iter().find_map(|n| epic_project(*n));
                    }
                }
                turn.material = turn.fixed.is_some() || !turn.epics.is_empty();
            }
            // thread_post で書いた発言（ターンの札とは別）
            ChatRole::Assistant if m.topic.is_some() => {
                let t = m.topic.clone().unwrap_or_default();
                out.insert(
                    m.id,
                    ReplyTopic {
                        project: t.project,
                        epics: t.epics,
                    },
                );
            }
            ChatRole::Assistant | ChatRole::System(_) => turn.members.push(m.id),
            ChatRole::Tool => {
                turn.members.push(m.id);
                if let Some(t) = &m.topic {
                    apply(&mut focus, t, epic_project);
                    for n in &t.epics {
                        if !turn.epics.contains(n) {
                            turn.epics.push(*n);
                        }
                    }
                    turn.material = true;
                }
            }
        }
    }
    end_turn(&mut turn, &focus, &mut out);
    out
}

/// Main session が最後に受けた入力の札を残す鍵（フォームの話題の既定に使う）。
const TURN_PROJECT_KEY: &str = "main_turn_project";

impl crate::Board {
    /// Main session に入力を届けたときに、その入力の札を覚える（札が無ければ消す）。
    pub fn note_main_input(&self, text: &str) -> crate::Result<()> {
        match input_tag(text) {
            Some(p) => self.set_meta(TURN_PROJECT_KEY, p),
            None => self.delete_meta(TURN_PROJECT_KEY),
        }
    }

    /// Main session が最後に受けた入力の札の Project。
    pub fn main_turn_project(&self) -> Option<String> {
        self.get_meta(TURN_PROJECT_KEY).ok().flatten()
    }

    /// Epic の Project の名前。
    pub fn epic_project_name(&self, epic_id: i64) -> Option<String> {
        let pid = self.get_epic(epic_id).ok()?.project_id?;
        Some(self.get_project(pid).ok()?.name)
    }

    /// やり取り（知らせ）の話題の Project の名前: Epic の Project、質問の対象（`project:N`・`epic:N`）、
    /// フォームの答え（`form:N`）ならフォームの Project。決まらなければ None。
    pub fn message_project(&self, m: &crate::Message) -> Option<String> {
        if let Some(id) = m.epic_id {
            return self.epic_project_name(id);
        }
        let r = m.reference.as_deref()?;
        let num = |p: &str| r.strip_prefix(p)?.parse::<i64>().ok();
        if let Some(id) = num("project:") {
            return self.get_project(id).ok().map(|p| p.name);
        }
        if let Some(id) = num("epic:") {
            return self.epic_project_name(id);
        }
        if let Some(id) = num("form:") {
            return self.get_form(id).ok()?.spec.project;
        }
        None
    }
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
        let got = message_topics(&msgs, Some("ccc".into()), &ep);
        let r = |p: &str, e: &[i64]| ReplyTopic {
            project: Some(p.into()),
            epics: e.to_vec(),
        };
        assert_eq!(got.get(&1), None);
        assert_eq!(got.get(&2), None);
        // ターンの全部の発言（入力・返事・道具）が同じ札
        for id in [3, 4, 5, 6, 7] {
            assert_eq!(got.get(&id), Some(&r("ccc", &[88, 87])), "{id}");
        }
        assert_eq!(got.get(&9), None);
        // 札の無い知らせは、知らせの Epic の Project（対象の ccc ではない）
        assert_eq!(got.get(&10), Some(&r("web", &[5])));
        assert_eq!(got.get(&11), Some(&r("web", &[5])));
        assert_eq!(got.get(&12), Some(&r("infra", &[])));
        assert_eq!(got.get(&14), Some(&r("infra", &[])));
        assert_eq!(got.get(&17), None);
        // 対象が無ければ、Epic の Project
        let got = message_topics(&msgs[2..7], None, &ep);
        assert_eq!(got.get(&7), Some(&r("ccc", &[88, 87])));
    }

    #[test]
    fn tagged_inputs_fix_the_turn_and_posts_keep_their_own_project() {
        let ep = |n: i64| match n {
            87 => Some("ccc".to_string()),
            5 => Some("web".to_string()),
            _ => None,
        };
        let post = |id: i64, p: &str, text: &str| ChatMessage {
            topic: project(p),
            ..msg(id, ChatRole::Assistant, text, None)
        };
        let msgs = vec![
            // 札の付いた人間の入力: 道具で ccc の Epic を読んでも web のまま（Epic は並べる）
            msg(1, ChatRole::Human, "[Project: web] 調子は？", None),
            msg(2, ChatRole::Tool, "mcp__ccc2__epic_get", epics(&[87])),
            msg(3, ChatRole::Assistant, "順調です", None),
            // 別の Project に書いた発言
            post(4, "infra", "infra の #9 が失敗しました"),
            msg(5, ChatRole::Assistant, "ほかは以上です", None),
            // 札の付いた知らせ
            msg(
                6,
                ChatRole::Ccc,
                "[ccc] [Project: infra] Task Board からの知らせ（1 件）",
                None,
            ),
            msg(7, ChatRole::Assistant, "見ます", None),
            // 札の無い雑談は「その他」
            msg(8, ChatRole::Human, "ありがとう", None),
            msg(9, ChatRole::Assistant, "どういたしまして", None),
        ];
        let got = message_topics(&msgs, None, &ep);
        let r = |p: &str, e: &[i64]| ReplyTopic {
            project: Some(p.into()),
            epics: e.to_vec(),
        };
        for id in [1, 2, 3, 5] {
            assert_eq!(got.get(&id), Some(&r("web", &[87])), "{id}");
        }
        assert_eq!(got.get(&4), Some(&r("infra", &[])));
        assert_eq!(got.get(&6), Some(&r("infra", &[])));
        assert_eq!(got.get(&7), Some(&r("infra", &[])));
        assert_eq!(got.get(&8), None);
        assert_eq!(got.get(&9), None);
    }

    #[test]
    fn tags_go_after_a_leading_slash_command() {
        assert_eq!(slash_head("/deck 資料"), Some("/deck ".len()));
        assert_eq!(slash_head("/acme-docs:deck"), Some("/acme-docs:deck".len()));
        assert_eq!(slash_head("/usr/bin を見て"), None);
        assert_eq!(slash_head("/ 空"), None);
        assert_eq!(slash_head("資料 /deck"), None);
        assert_eq!(
            with_tag("web", "資料を作って"),
            "[Project: web] 資料を作って"
        );
        assert_eq!(
            with_tag("web", "/deck 資料を作って"),
            "/deck [Project: web] 資料を作って"
        );
        assert_eq!(with_tag("web", "/deck"), "/deck [Project: web]");
        assert_eq!(
            prefix_after_slash("（Task 3.1 について）", "/deck 直して"),
            "/deck （Task 3.1 について）直して"
        );
        assert_eq!(
            prefix_after_slash("（Task 3.1 について）", "直して"),
            "（Task 3.1 について）直して"
        );
        // 付けた札は読み直せる（会話の絞り込みで正しい Project に出る）
        for t in [
            "資料を作って",
            "/deck 資料を作って",
            "/acme-docs:deck\n資料",
        ] {
            let s = with_tag("web", t);
            assert_eq!(input_tag(&s), Some("web"), "{s}");
        }
    }

    #[test]
    fn slash_command_inputs_keep_their_project_turn() {
        let msgs = vec![
            msg(
                1,
                ChatRole::Human,
                "/deck [Project: web] 資料を作って",
                None,
            ),
            msg(2, ChatRole::Assistant, "作ります", None),
        ];
        let got = message_topics(&msgs, None, &|_| None);
        for id in [1, 2] {
            assert_eq!(
                got.get(&id).and_then(|r| r.project.as_deref()),
                Some("web"),
                "{id}"
            );
        }
    }

    #[test]
    fn tags_are_read_and_stripped() {
        assert_eq!(tag("web"), "[Project: web]");
        assert_eq!(input_tag("[Project: web] こんにちは"), Some("web"));
        assert_eq!(input_tag("[ccc] [Project: my app] 知らせ"), Some("my app"));
        assert_eq!(
            input_tag("<pasted_content id=\"1\">[Project: web] 長い文</pasted_content id=\"1\">"),
            Some("web")
        );
        assert_eq!(input_tag("こんにちは [Project: web]"), None);
        assert_eq!(input_tag("[Project: ] x"), None);
        assert_eq!(input_tag("[ccc] 知らせ"), None);
        assert_eq!(strip_tag("[Project: web] こんにちは"), "こんにちは");
        assert_eq!(strip_tag("[ccc] [Project: web] 知らせ"), "[ccc] 知らせ");
        assert_eq!(strip_tag("そのまま"), "そのまま");
        // 先頭のスラッシュコマンドの後ろの札（skill ボタンで入れた `/名前`。Epic #272）
        assert_eq!(input_tag("/deck [Project: web] 資料を作って"), Some("web"));
        assert_eq!(input_tag("/acme-docs:deck [Project: web]"), Some("web"));
        assert_eq!(
            strip_tag("/deck [Project: web] 資料を作って"),
            "/deck 資料を作って"
        );
        assert_eq!(input_tag("/usr/bin [Project: web] x"), None);
        assert_eq!(input_tag("/deck 資料 [Project: web]"), None);
        assert_eq!(
            thread_post(
                "mcp__ccc2__thread_post",
                &json!({"project": "web", "text": " 本文 "})
            ),
            Some(("web".into(), "本文".into()))
        );
        assert_eq!(
            thread_post("mcp__ccc2__thread_post", &json!({"project": "web"})),
            None
        );
        assert_eq!(thread_post("mcp__ccc2__epic_get", &json!({})), None);
    }
}

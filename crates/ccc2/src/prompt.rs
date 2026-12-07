//! claude が人間に確認・質問をして止まったときに、画面のボタンで答えるための決まりごと。
//!
//! Claude Code の画面の作り（選択肢の並び・キー・状態報告の文言）に頼る部分は、すべてここにまとめる
//! （Claude Code 2.1.322 で確かめた。`docs/ccc2-answer-buttons.md`）。Claude Code が変わったら、ここだけを直す。
//!
//! - `find`: 状態の報告（OSC 7501 の kind と msg）・中継で受け取った道具の呼び出しの中身・今の画面から、
//!   何を聞かれているかを決める。合わない・わからないときは `Found::Terminal`（ボタンを出さない）
//! - `question_steps` / `permission_steps`: 押されたボタンを、端末に送る手順（キー・貼り付け・画面の確かめ）にする
//!
//! 手順には画面の確かめ（`Step::Expect`）を挟み、送る側（`answer.rs`）は、確かめが外れたらそこで止める。

use ccc2_relay::{Question, ToolDetail};

/// 中継で受け取った道具の呼び出し 1 つ（新しいものほど後ろ）。
pub struct Call<'a> {
    pub name: &'a str,
    pub detail: &'a ToolDetail,
}

/// 何を聞かれているか。
#[derive(Debug, Clone, PartialEq)]
pub enum Found {
    /// AskUserQuestion の質問（入力の順）
    Questions(Vec<Question>),
    /// 道具を使ってよいかの確認
    Permission(Permission),
    /// ボタンでは答えられない（理由）。ターミナルで答えてもらう
    Terminal(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Permission {
    /// 道具の名前（中継で受け取ったもの）
    pub tool: String,
    /// 対象（コマンド・ファイル・URL など）と、claude が付けた説明
    pub target: String,
    pub description: String,
    /// 画面に出ている選択肢（番号の順）
    pub options: Vec<PermOption>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PermOption {
    /// 画面の番号（数字キーでその場で決まる）
    pub number: u32,
    /// 画面の文言（英語のまま）
    pub text: String,
    pub kind: PermKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermKind {
    /// Yes
    Allow,
    /// Yes, and don't ask again …
    AlwaysAllow,
    /// そのほかの Yes, and …（モードの切り替えなど）
    AllowMore,
    /// No …
    Deny,
}

impl PermKind {
    pub fn label(self) -> &'static str {
        match self {
            PermKind::Allow => "許可",
            PermKind::AlwaysAllow => "常に許可",
            PermKind::AllowMore => "許可（ほかの指定つき）",
            PermKind::Deny => "拒否",
        }
    }
}

/// 質問 1 つへの答え。
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    /// 単一選択: 選んだ選択肢（0 から）
    Pick(usize),
    /// 単一選択: 自由入力
    Other(String),
    /// 複数選択: 選んだ選択肢（0 から）と自由入力
    Multi {
        picks: Vec<usize>,
        other: Option<String>,
    },
}

/// 端末に送る手順 1 つ。
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// キーを押す（`1` / `down` / `enter` など）
    Keys(Vec<String>),
    /// 文字を貼り付けて Enter（実行基盤の terminal.send を force で）
    Paste(String),
    /// 画面にこの文字が出るまで待つ（空白を除いて比べる）。出なければ止める
    Expect(String),
    /// 複数選択の自由入力の行（この文字）にチェックが入っていなければ Enter で入れ、入ったことを確かめる
    CheckOn(String),
}

/// 状態の報告の msg のうち、中身が長くて省かれたときの決まった文言。
const GENERIC_QUESTION: [&str; 2] = ["input needed", "answer question"];
const GENERIC_PERMISSION: &str = "permission prompt";
/// 確かめに使う質問文の長さ（文字数。長い質問は画面で折り返すので頭だけ見る）
const EXPECT_CHARS: usize = 40;
/// 複数選択の行の印
const UNCHECKED: &str = "[ ]";
const CHECKED: &str = "[✔]";
/// 複数の質問・複数選択の最後に出る確認画面の、送る行
const SUBMIT_ANSWERS: &str = "Submit answers";

/// 状態の報告（7501 の blocked）が、ログインのエラーで回を終えた印か（`kind=auth`）。
///
/// Claude Code（2.1.337 の JS で確かめた）は、回が `authentication_failed` などで終わると
/// `state=blocked:kind=auth`（msg はエラーの文）を出し、次の回が始まるまで出し続ける。確認の画面ではなく、
/// 入力欄はふだんどおり使える（打った文で次の回が始まり `working` に戻る）。
/// そのため、送信待ちはこの間も届けてよい（docs/ccc2-auth-retry.md）。
pub fn is_login_error(kind: Option<&str>) -> bool {
    kind == Some("auth")
}

/// 状態の報告・中継の中身・画面から、何を聞かれているかを決める。
pub fn find(kind: Option<&str>, msg: &str, calls: &[Call], screen: &str) -> Found {
    match kind {
        Some("question") => find_questions(msg, calls, screen),
        Some("permission") => find_permission(msg, calls, screen),
        _ => Found::Terminal("この確認はボタンでは答えられません".into()),
    }
}

fn find_questions(msg: &str, calls: &[Call], screen: &str) -> Found {
    let asked: Vec<&Vec<Question>> = calls
        .iter()
        .rev()
        .filter_map(|c| match c.detail {
            ToolDetail::Questions { questions } => Some(questions),
            _ => None,
        })
        .collect();
    if asked.is_empty() {
        return Found::Terminal(NO_RELAY.into());
    }
    let m = collapse(msg);
    let hit = asked
        .iter()
        .find(|qs| question_msg(qs) == m)
        .or_else(|| GENERIC_QUESTION.contains(&m.as_str()).then(|| &asked[0]));
    let Some(qs) = hit else {
        return Found::Terminal(MISMATCH.into());
    };
    if let Some(why) = unsupported(qs) {
        return Found::Terminal(why.into());
    }
    // 画面に出ているのが、この質問の 1 問目と選択肢であること
    if !contains(screen, &head(&qs[0].question)) || !options_on_screen(screen, &qs[0]) {
        return Found::Terminal(SCREEN_MISMATCH.into());
    }
    Found::Questions(qs.to_vec())
}

fn find_permission(msg: &str, calls: &[Call], screen: &str) -> Found {
    let Some(options) = permission_options(screen) else {
        return Found::Terminal("画面から確認の選択肢を読み取れません".into());
    };
    let targets: Vec<(&str, &str, &str)> = calls
        .iter()
        .rev()
        .filter_map(|c| match c.detail {
            ToolDetail::Target {
                target,
                description,
            } => Some((c.name, target.as_str(), description.as_str())),
            _ => None,
        })
        .collect();
    if targets.is_empty() {
        return Found::Terminal(NO_RELAY.into());
    }
    let m = collapse(msg);
    let hit = if m == GENERIC_PERMISSION {
        // 長すぎて省かれた: 対象の頭が画面に出ている最新のもの
        targets
            .iter()
            .find(|(_, t, _)| !t.is_empty() && contains(screen, &head(t)))
    } else if let Some(rest) = m.strip_prefix("approve ") {
        match rest.split_once(": ") {
            // approve <表示名>: <コマンド・ファイル・URL>
            Some((_, target)) => targets.iter().find(|(_, t, _)| collapse(t) == target),
            // approve <表示名>（MCP などの道具は対象が入らない）
            None => targets
                .iter()
                .find(|(n, _, _)| contains(rest, short_name(n))),
        }
    } else {
        None
    };
    let Some((tool, target, description)) = hit else {
        return Found::Terminal(MISMATCH.into());
    };
    Found::Permission(Permission {
        tool: tool.to_string(),
        target: target.to_string(),
        description: description.to_string(),
        options,
    })
}

const NO_RELAY: &str = "中継から確認の中身を受け取れていません（中継が無効・リモートなど）";
const MISMATCH: &str = "状態の報告と、中継で受け取った中身が合いません";
const SCREEN_MISMATCH: &str = "画面に出ている確認が、中継で受け取った中身と合いません";

/// ボタンで答えられない質問なら、その理由。
fn unsupported(qs: &[Question]) -> Option<&'static str> {
    if qs.is_empty() || qs.len() > 4 {
        return Some("質問の数が想定と違います");
    }
    for q in qs {
        if q.options.is_empty() || q.options.len() > 8 {
            return Some("選択肢の数が想定と違います");
        }
        // 見本（preview）付きは画面の作りが違う（自由入力の行が無く、数字キーで決まらない）
        if q.options.iter().any(|o| o.preview) {
            return Some("見本付きの選択肢はボタンでは答えられません");
        }
    }
    None
}

/// AskUserQuestion で止まったときの、状態の報告の msg（1 問目と、その選択肢）。
pub fn question_msg(qs: &[Question]) -> String {
    let Some(q) = qs.first() else {
        return String::new();
    };
    let labels: Vec<&str> = q.options.iter().map(|o| o.label.as_str()).collect();
    let s = if labels.is_empty() {
        format!("answer: {}", q.question)
    } else {
        format!("answer: {} ({})", q.question, labels.join(" · "))
    };
    collapse(&s)
}

/// 押された答えを、端末に送る手順にする。
pub fn question_steps(qs: &[Question], answers: &[Answer]) -> Result<Vec<Step>, String> {
    if answers.len() != qs.len() {
        return Err("すべての質問に答えてください".into());
    }
    let mut steps = vec![];
    for (q, a) in qs.iter().zip(answers) {
        let n = q.options.len();
        steps.push(Step::Expect(head(&q.question)));
        match (q.multi_select, a) {
            (false, Answer::Pick(i)) if *i < n => steps.push(key(digit(i + 1))),
            (false, Answer::Other(text)) => {
                let text = one_line(text).ok_or("自由入力が空です")?;
                // 空の自由入力の行で数字を押すと、その行に移るだけ（決まらない）
                steps.push(key(digit(n + 1)));
                steps.push(Step::Paste(text));
            }
            (true, Answer::Multi { picks, other }) => {
                if picks.is_empty() && other.is_none() {
                    return Err("選択肢を 1 つ以上選んでください".into());
                }
                if picks.iter().any(|i| *i >= n) {
                    return Err("選択肢の番号が範囲の外です".into());
                }
                // 数字キーはチェックを切り替えるだけで、カーソルは先頭のまま
                steps.push(Step::Expect(format!("❯ 1. {UNCHECKED}")));
                let mut sorted = picks.clone();
                sorted.sort_unstable();
                sorted.dedup();
                for i in &sorted {
                    steps.push(key(digit(i + 1)));
                }
                match other {
                    Some(text) => {
                        let text = one_line(text).ok_or("自由入力が空です")?;
                        // 自由入力の行へ下りて貼り付ける（Enter でチェックが外れるので入れ直す）
                        steps.push(Step::Keys(vec!["down".into(); n]));
                        steps.push(Step::Paste(text.clone()));
                        steps.push(Step::CheckOn(text));
                        steps.push(key("down"));
                    }
                    None => steps.push(Step::Keys(vec!["down".into(); n + 1])),
                }
                // 選択肢の下の Next / Submit の行
                steps.push(Step::Expect("❯ Next|❯ Submit".into()));
                steps.push(key("enter"));
            }
            _ => return Err("答えの形が質問と合いません".into()),
        }
    }
    // 1 問だけの単一選択はその場で送られる。それ以外は最後に確認画面が出る
    if qs.len() > 1 || qs.iter().any(|q| q.multi_select) {
        steps.push(Step::Expect(format!("1. {SUBMIT_ANSWERS}")));
        steps.push(key("1"));
    }
    Ok(steps)
}

/// 権限の確認の選択肢を押したときの手順。
pub fn permission_steps(o: &PermOption) -> Vec<Step> {
    vec![
        Step::Expect(format!("{}. {}", o.number, head(&o.text))),
        key(digit(o.number as usize)),
    ]
}

/// 画面に出ている権限の確認の選択肢（最後の番号付きの並びで、Yes で始まり No を含むもの）。
pub fn permission_options(screen: &str) -> Option<Vec<PermOption>> {
    let rows = last_rows(screen);
    if !rows.first()?.1.starts_with("Yes") || !rows.iter().any(|(_, t)| t.starts_with("No")) {
        return None;
    }
    Some(
        rows.into_iter()
            .map(|(number, text)| {
                let kind = if text == "Yes" {
                    PermKind::Allow
                } else if text.starts_with("Yes, and don't ask again") {
                    PermKind::AlwaysAllow
                } else if text.starts_with("Yes") {
                    PermKind::AllowMore
                } else {
                    PermKind::Deny
                };
                PermOption { number, text, kind }
            })
            .collect(),
    )
}

/// 画面の最後の番号付きの並びが、この質問の選択肢の順になっているか。
fn options_on_screen(screen: &str, q: &Question) -> bool {
    let rows = last_rows_with_rest(screen);
    rows.len() > q.options.len()
        && q.options.iter().zip(&rows).all(|(o, (_, text, rest))| {
            let t = if q.multi_select {
                match text
                    .strip_prefix(UNCHECKED)
                    .or_else(|| text.strip_prefix(CHECKED))
                {
                    Some(t) => t.trim_start(),
                    None => return false,
                }
            } else {
                text.as_str()
            };
            label_matches(t, &o.label) || wrapped_label_matches(t, rest, &o.label)
        })
}

/// 長い選択肢の名前が画面の幅で折り返されたとき: 番号の行と、その下の行（説明が続く）をつないだものが名前で始まる。
fn wrapped_label_matches(shown: &str, rest: &str, label: &str) -> bool {
    let (s, l) = (compact(shown), compact(label));
    !s.is_empty() && l.starts_with(&s) && format!("{s}{}", compact(rest)).starts_with(&l)
}

/// 画面の行の文字が選択肢の名前か（長い名前は画面で切れて「…」になる）。
fn label_matches(shown: &str, label: &str) -> bool {
    let (s, l) = (compact(shown), compact(label));
    if s == l {
        return true;
    }
    match s.strip_suffix('…') {
        Some(p) => !p.is_empty() && l.starts_with(p),
        None => false,
    }
}

/// `last_rows` と同じ並びに、それぞれの行の下の、次の番号の行までの文字（折り返し・説明）を付けたもの。
fn last_rows_with_rest(screen: &str) -> Vec<(u32, String, String)> {
    let mut group: Vec<(u32, String, String)> = vec![];
    let mut in_group = false;
    for line in left_column(screen) {
        match numbered(&line) {
            Some((1, text)) => {
                group = vec![(1, text, String::new())];
                in_group = true;
            }
            Some((n, text)) if group.last().is_some_and(|(m, ..)| *m + 1 == n) => {
                group.push((n, text, String::new()));
                in_group = true;
            }
            Some(_) => in_group = false,
            None => {
                if in_group && let Some(last) = group.last_mut() {
                    last.2.push_str(&line);
                }
            }
        }
    }
    group
}

/// 画面の最後の、1 から始まる番号付きの行の並び（番号と文字）。
fn last_rows(screen: &str) -> Vec<(u32, String)> {
    let mut group: Vec<(u32, String)> = vec![];
    for line in left_column(screen) {
        let Some((n, text)) = numbered(&line) else {
            continue;
        };
        if n == 1 {
            group = vec![(n, text)];
        } else if group.last().is_some_and(|(m, _)| *m + 1 == n) {
            group.push((n, text));
        }
    }
    group
}

/// `❯ 2. みかん` / `  2. [ ] 青` → (2, "みかん" / "[ ] 青")
fn numbered(line: &str) -> Option<(u32, String)> {
    let s = line.trim_start();
    let s = s.strip_prefix('❯').unwrap_or(s).trim_start();
    let dot = s.find(". ")?;
    let n: u32 = s[..dot].parse().ok()?;
    Some((n, s[dot + 2..].trim().to_string()))
}

/// 画面の各行の、左の欄（右に別の欄があると `│` で区切られている）。
///
/// 行の頭の `│` は区切りではなく、複数行の質問文の左に付く線（gutter）なので外して読む
/// （Claude Code 2.1.322 は改行を含む質問文を `│ 1 行目` `│ 2 行目` と描く）。
fn left_column(screen: &str) -> Vec<String> {
    screen
        .lines()
        .map(|l| {
            let l = gutter_text(l).unwrap_or(l);
            l.split('│').next().unwrap_or("").trim_end().to_string()
        })
        .collect()
}

/// 行の頭（空白 2 つまで）に付いた `│` の線の右の文字。右の欄との区切りの `│` は、左の欄の幅だけ空白が並んだ後に来るので、ここには当たらない。
fn gutter_text(line: &str) -> Option<&str> {
    let rest = line.trim_start_matches(' ');
    if line.len() - rest.len() > 2 {
        return None;
    }
    rest.strip_prefix('│')
}

/// 画面にこの文字が出ているか（空白を除いて比べる。`|` で区切ればどれか 1 つ）。
pub fn contains(screen: &str, want: &str) -> bool {
    let s = compact(&left_column(screen).join("\n"));
    want.split('|').any(|w| {
        let w = compact(w);
        !w.is_empty() && s.contains(&w)
    })
}

/// 複数選択の自由入力の行のチェックの様子（入っている / 外れている / 見つからない）。
pub fn other_checked(screen: &str, text: &str) -> Option<bool> {
    if contains(screen, &format!("{CHECKED} {text}")) {
        Some(true)
    } else if contains(screen, &format!("{UNCHECKED} {text}")) {
        Some(false)
    } else {
        None
    }
}

fn compact(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

/// 空白をまとめて 1 つにする（状態の報告の msg と同じ形）。
fn collapse(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn head(s: &str) -> String {
    collapse(s).chars().take(EXPECT_CHARS).collect()
}

/// `mcp__server__tool` → `tool`
fn short_name(name: &str) -> &str {
    name.rsplit("__").next().unwrap_or(name)
}

fn one_line(s: &str) -> Option<String> {
    let t = collapse(s);
    (!t.is_empty()).then_some(t)
}

fn digit(n: usize) -> String {
    n.to_string()
}

fn key(k: impl Into<String>) -> Step {
    Step::Keys(vec![k.into()])
}

#[cfg(test)]
mod tests {
    use super::*;
    use ccc2_relay::Choice;

    // 自己テスト（epic-29）で読み取った画面: 改行を含む質問文は、左に `│` の線が付く
    const GUTTER: &str = "────────────────────────────────────────\n\
 ☐ 自己テスト1\n\
\n\
│ 自己テスト1: `prompt.rs` の照合を確かめます。\n\
│ 2 行目の説明です。**強調** もあります。どれにしますか?\n\
\n\
❯ 1. `code` を含む選択肢\n\
     バッククォート付き\n\
  2. とても長い選択肢の名前です。端末の幅で折り返されるかどうかを確かめるために、わざと長くしています。まだ続きます。\n\
     長い名前\n\
  3. 普通の選択肢 (Recommended)\n\
     推奨の印付き\n\
  4. Type something.\n\
────────────────────────────────────────\n\
  5. Chat about this\n\
\n\
Enter to select · ↑/↓ to navigate · Esc to cancel\n";

    #[test]
    fn a_long_label_wrapped_on_the_screen_still_matches() {
        let long = "とても長い選択肢の名前です。端末の幅で折り返されるかどうかを確かめるために、わざと長くしています。";
        let qs = [q("どれにしますか?", false, &["短い", long])];
        let screen = "どれにしますか?\n❯ 1. 短い\n  2. とても長い選択肢の名前です。端末の幅で折り返される\n     かどうかを確かめるために、わざと長くしています。\n     説明の行\n  3. Type something.\n";
        assert!(options_on_screen(screen, &qs[0]));
        // 違う名前は合わない
        let other = [q(
            "どれにしますか?",
            false,
            &["短い", "とても長い選択肢の名前です。別の続き"],
        )];
        assert!(!options_on_screen(screen, &other[0]));
    }

    #[test]
    fn multi_line_question_with_a_gutter_is_found() {
        let qs = vec![q(
            "自己テスト1: `prompt.rs` の照合を確かめます。\n2 行目の説明です。**強調** もあります。どれにしますか?",
            false,
            &[
                "`code` を含む選択肢",
                "とても長い選択肢の名前です。端末の幅で折り返されるかどうかを確かめるために、わざと長くしています。まだ続きます。",
                "普通の選択肢 (Recommended)",
            ],
        )];
        let detail = ToolDetail::Questions {
            questions: qs.clone(),
        };
        let calls = [Call {
            name: "AskUserQuestion",
            detail: &detail,
        }];
        let found = find(Some("question"), &question_msg(&qs), &calls, GUTTER);
        assert_eq!(found, Found::Questions(qs.clone()));
        // 送るときの確かめ（質問文の頭）も、線の右を読む
        assert!(contains(GUTTER, &head(&qs[0].question)));
        // 右に別の欄がある画面の区切りは、今まで通り左の欄だけを読む
        assert_eq!(gutter_text("      │ 31"), None);
        assert_eq!(gutter_text("│ 2 行目"), Some(" 2 行目"));
    }

    fn q(text: &str, multi: bool, labels: &[&str]) -> Question {
        Question {
            question: text.into(),
            header: String::new(),
            options: labels
                .iter()
                .map(|l| Choice {
                    label: l.to_string(),
                    description: String::new(),
                    preview: false,
                })
                .collect(),
            multi_select: multi,
        }
    }

    // 自己テストで読み取った画面（右に別の欄がある）
    const SINGLE: &str = "自己テスト1: 単一選択です。どれにしますか?                                              │ 30      Text { id: u64, text: String },\n\
                                                                                        │ 31\n\
❯ 1. りんご                                                                             │ 32      Tool { id: u64, name: String },\n\
     1 番目                                                                             │ 33 +    ToolUse {\n\
  2. みかん                                                                             │ 34 +        id: u64,\n\
     2 番目                                                                             │ 35\n\
  3. ぶどう                                                                             │ 36\n\
     3 番目                                                                             │ 37\n\
  4. Type something.                                                                    │ 38\n\
────────────────────────────────────────────────────────────────────────────────────────│ 39\n\
  5. Chat about this                                                                    │ 40  }\n\
Enter to select · ↑/↓ to navigate · Esc to cancel                                       │ 42\n";

    const MULTI: &str = "←  ☐ テスト2  ✔ Submit  →\n\
自己テスト2: 複数選択です。どれを選びますか?\n\
❯ 1. [ ] 赤\n\
         1 番目\n\
  2. [ ] 青\n\
  3. [ ] 緑\n\
  4. [ ] Type something\n\
     Submit\n\
─────────────\n\
  5. Chat about this\n";

    const BASH: &str = "⏺ 1. 先に読む\n\
 Bash command\n\
   cargo test -p ccc2\n\
   テストを回す\n\
 Do you want to proceed?\n\
 ❯ 1. Yes\n\
   2. Yes, and don't ask again for: cargo test *\n\
   3. No\n\
 Esc to cancel · Tab to amend\n";

    fn call<'a>(name: &'a str, d: &'a ToolDetail) -> Call<'a> {
        Call { name, detail: d }
    }

    #[test]
    fn the_status_message_matches_what_claude_reports() {
        // 自己テストで 7501 に届いた msg
        let qs = vec![q(
            "自己テスト1: 単一選択です。どれにしますか?",
            false,
            &["りんご", "みかん", "ぶどう"],
        )];
        assert_eq!(
            question_msg(&qs),
            "answer: 自己テスト1: 単一選択です。どれにしますか? (りんご · みかん · ぶどう)"
        );
    }

    #[test]
    fn a_question_is_found_only_when_report_relay_and_screen_agree() {
        let qs = vec![q(
            "自己テスト1: 単一選択です。どれにしますか?",
            false,
            &["りんご", "みかん", "ぶどう"],
        )];
        let d = ToolDetail::Questions {
            questions: qs.clone(),
        };
        let old = ToolDetail::Questions {
            questions: vec![q("前の質問?", false, &["a", "b"])],
        };
        let calls = [call("AskUserQuestion", &old), call("AskUserQuestion", &d)];
        let msg = question_msg(&qs);
        assert_eq!(
            find(Some("question"), &msg, &calls, SINGLE),
            Found::Questions(qs.clone())
        );
        // 省かれた msg でも、画面が合えば最新のもの
        assert_eq!(
            find(Some("question"), "input needed", &calls, SINGLE),
            Found::Questions(qs)
        );
        // msg が別の質問を指す・画面が違う・中継の中身が無い
        assert_eq!(
            find(Some("question"), "answer: 別? (x · y)", &calls, SINGLE),
            Found::Terminal(MISMATCH.into())
        );
        assert_eq!(
            find(Some("question"), &msg, &calls, MULTI),
            Found::Terminal(SCREEN_MISMATCH.into())
        );
        assert_eq!(
            find(Some("question"), &msg, &[], SINGLE),
            Found::Terminal(NO_RELAY.into())
        );
        // 選択肢の順が画面と違う
        let swapped = vec![q(
            "自己テスト1: 単一選択です。どれにしますか?",
            false,
            &["みかん", "りんご", "ぶどう"],
        )];
        let d2 = ToolDetail::Questions {
            questions: swapped.clone(),
        };
        assert!(matches!(
            find(
                Some("question"),
                &question_msg(&swapped),
                &[call("AskUserQuestion", &d2)],
                SINGLE
            ),
            Found::Terminal(_)
        ));
        // 状態の報告が質問・権限以外
        assert!(matches!(
            find(Some("auth"), "", &calls, SINGLE),
            Found::Terminal(_)
        ));
    }

    #[test]
    fn multi_select_rows_are_read_with_their_boxes() {
        let qs = vec![q(
            "自己テスト2: 複数選択です。どれを選びますか?",
            true,
            &["赤", "青", "緑"],
        )];
        let d = ToolDetail::Questions {
            questions: qs.clone(),
        };
        assert_eq!(
            find(
                Some("question"),
                &question_msg(&qs),
                &[call("AskUserQuestion", &d)],
                MULTI
            ),
            Found::Questions(qs)
        );
    }

    #[test]
    fn previews_are_left_to_the_terminal() {
        let mut qs = vec![q("どれ?", false, &["a", "b"])];
        qs[0].options[0].preview = true;
        assert!(unsupported(&qs).is_some());
        assert!(unsupported(&[q("どれ?", false, &["a", "b"])]).is_none());
    }

    #[test]
    fn single_select_steps() {
        let qs = vec![q("どれ?", false, &["a", "b", "c"])];
        assert_eq!(
            question_steps(&qs, &[Answer::Pick(1)]).unwrap(),
            vec![Step::Expect("どれ?".into()), key("2")]
        );
        // 自由入力: 入力の行（選択肢の数+1）に移って貼り付ける
        assert_eq!(
            question_steps(&qs, &[Answer::Other(" ばな\nな ".into())]).unwrap(),
            vec![
                Step::Expect("どれ?".into()),
                key("4"),
                Step::Paste("ばな な".into())
            ]
        );
        assert!(question_steps(&qs, &[Answer::Other("  ".into())]).is_err());
        assert!(question_steps(&qs, &[Answer::Pick(3)]).is_err());
        assert!(question_steps(&qs, &[]).is_err());
    }

    #[test]
    fn multi_select_and_several_questions_end_on_the_review_screen() {
        let qs = vec![
            q("自己テスト3a?", false, &["りんご", "みかん", "ぶどう"]),
            q("自己テスト3b?", true, &["赤", "青", "緑"]),
        ];
        // 自己テスト 3 で claude に届いた手順
        assert_eq!(
            question_steps(
                &qs,
                &[
                    Answer::Other("ばなな".into()),
                    Answer::Multi {
                        picks: vec![2, 0],
                        other: None
                    }
                ]
            )
            .unwrap(),
            vec![
                Step::Expect("自己テスト3a?".into()),
                key("4"),
                Step::Paste("ばなな".into()),
                Step::Expect("自己テスト3b?".into()),
                Step::Expect("❯ 1. [ ]".into()),
                key("1"),
                key("3"),
                Step::Keys(vec!["down".into(); 4]),
                Step::Expect("❯ Next|❯ Submit".into()),
                key("enter"),
                Step::Expect("1. Submit answers".into()),
                key("1"),
            ]
        );
        // 自己テスト 5: 複数選択の自由入力
        let one = vec![qs[1].clone()];
        assert_eq!(
            question_steps(
                &one,
                &[Answer::Multi {
                    picks: vec![1],
                    other: Some("ばなな".into())
                }]
            )
            .unwrap(),
            vec![
                Step::Expect("自己テスト3b?".into()),
                Step::Expect("❯ 1. [ ]".into()),
                key("2"),
                Step::Keys(vec!["down".into(); 3]),
                Step::Paste("ばなな".into()),
                Step::CheckOn("ばなな".into()),
                key("down"),
                Step::Expect("❯ Next|❯ Submit".into()),
                key("enter"),
                Step::Expect("1. Submit answers".into()),
                key("1"),
            ]
        );
        assert!(
            question_steps(
                &one,
                &[Answer::Multi {
                    picks: vec![],
                    other: None
                }]
            )
            .is_err()
        );
        // 単一選択の質問に複数選択の答え
        assert!(
            question_steps(
                &qs,
                &[
                    Answer::Multi {
                        picks: vec![0],
                        other: None
                    },
                    Answer::Pick(0)
                ]
            )
            .is_err()
        );
    }

    #[test]
    fn permission_options_come_from_the_screen() {
        let o = permission_options(BASH).unwrap();
        assert_eq!(
            o.iter().map(|x| (x.number, x.kind)).collect::<Vec<_>>(),
            vec![
                (1, PermKind::Allow),
                (2, PermKind::AlwaysAllow),
                (3, PermKind::Deny)
            ]
        );
        assert_eq!(
            permission_steps(&o[1]),
            vec![
                Step::Expect("2. Yes, and don't ask again for: cargo test".into()),
                key("2")
            ]
        );
        // Edit の並び（モードの切り替え）・WebFetch の「No, and tell …」
        let edit = "Do you want to make this edit?\n❯ 1. Yes\n  2. Yes, and switch to accept edits (auto-approve file edits) for this session (shift+tab)\n  3. No\n";
        let kinds: Vec<PermKind> = permission_options(edit)
            .unwrap()
            .iter()
            .map(|x| x.kind)
            .collect();
        assert_eq!(
            kinds,
            [PermKind::Allow, PermKind::AllowMore, PermKind::Deny]
        );
        let web = "❯ 1. Yes\n  2. No, and tell Claude what to do differently (esc)\n";
        assert_eq!(permission_options(web).unwrap()[1].kind, PermKind::Deny);
        // 質問の画面は権限の確認ではない
        assert!(permission_options(SINGLE).is_none());
    }

    #[test]
    fn a_permission_is_found_by_its_target() {
        let bash = ToolDetail::Target {
            target: "cargo test -p ccc2".into(),
            description: "テストを回す".into(),
        };
        let mcp = ToolDetail::Target {
            target: "{}".into(),
            description: String::new(),
        };
        let calls = [call("Bash", &bash), call("mcp__ccc2__my_epic", &mcp)];
        let Found::Permission(p) = find(
            Some("permission"),
            "approve Bash: cargo test -p ccc2",
            &calls,
            BASH,
        ) else {
            panic!()
        };
        assert_eq!((p.tool.as_str(), p.options.len()), ("Bash", 3));
        let Found::Permission(p) = find(
            Some("permission"),
            "approve ccc2 - my_epic (MCP)",
            &calls,
            BASH,
        ) else {
            panic!()
        };
        assert_eq!(p.tool, "mcp__ccc2__my_epic");
        // 省かれた msg は、対象が画面に出ていれば
        assert!(matches!(
            find(Some("permission"), "permission prompt", &calls, BASH),
            Found::Permission(_)
        ));
        // 対象が違う・中継の中身が無い・画面に選択肢が無い・知らない文言
        assert_eq!(
            find(Some("permission"), "approve Bash: rm -rf /", &calls, BASH),
            Found::Terminal(MISMATCH.into())
        );
        assert_eq!(
            find(
                Some("permission"),
                "approve Bash: cargo test -p ccc2",
                &[],
                BASH
            ),
            Found::Terminal(NO_RELAY.into())
        );
        assert!(matches!(
            find(
                Some("permission"),
                "approve Bash: cargo test -p ccc2",
                &calls,
                SINGLE
            ),
            Found::Terminal(_)
        ));
        assert_eq!(
            find(Some("permission"), "approve plan", &calls, BASH),
            Found::Terminal(MISMATCH.into())
        );
    }

    #[test]
    fn checking_the_other_row() {
        let s = "  4. [ ] ばなな\n❯    Submit\n";
        assert_eq!(other_checked(s, "ばなな"), Some(false));
        assert_eq!(other_checked("❯ 4. [✔] ばなな", "ばなな"), Some(true));
        assert_eq!(other_checked(s, "りんご"), None);
        assert!(contains("❯    Submit", "❯ Next|❯ Submit"));
        assert!(!contains("     Submit", "❯ Next|❯ Submit"));
    }
}

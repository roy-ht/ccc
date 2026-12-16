//! Main session の会話の、Project のフィルタ（チップ）と未読の数（specs/ccc2/threads.md・docs/ccc2-chat-filter.md）。
//!
//! - 発言ごとの話題の札（ccc2_board::topic::message_topics）の Project で会話を絞り込む。札の無い発言は「その他」
//! - チップ: 「すべて」（絞り込まない）・最近の Project（直近 7 日に札に出たものを新しい順に最大 5 つ。未読・答え待ちの
//!   ある Project と選んでいる Project は必ず）・「その他」・「ほか ▾」（並んでいない Project の一覧）
//! - 未読: claude の返事・[ccc] の知らせ・フォームのうち、既読の位置より新しいもの。既読になるのは、そのチップを選んで
//!   会話の欄を見ているときだけ（「すべて」・TUI・ほかのチップで見ても減らさない）
//! - 既読の位置はアカウントごとに `chat-read.json` に保存する。初めて使うときは、その時より前のものを未読にしない
//! - 答え待ち: 答えていないフォームと、人間へのレビュー依頼（答えていないもの）の数
//!
//! 判定は描画から切り離し、ここに集める（テストは下）。

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

/// 「その他」の鍵（Project の名前は # を含められないので重ならない）。
pub(super) const OTHER: &str = "#other";
/// 最近の Project を数える期間（ミリ秒）。
pub(super) const RECENT_MS: i64 = 7 * 24 * 60 * 60 * 1000;
/// 最近の Project として並べる数の上限。
pub(super) const RECENT_MAX: usize = 5;

/// 会話の欄の絞り込み。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) enum ChatFilter {
    /// 絞り込まない
    #[default]
    All,
    /// どの Project の札も無い発言
    Other,
    /// その Project の札の発言（登録の名前）
    Project(String),
}

impl ChatFilter {
    /// 未読を数える鍵（「すべて」は None）。
    pub(super) fn key(&self) -> Option<&str> {
        match self {
            ChatFilter::All => None,
            ChatFilter::Other => Some(OTHER),
            ChatFilter::Project(p) => Some(p),
        }
    }

    /// 札の鍵（Project の名前か OTHER）の発言を出すか。
    pub(super) fn shows(&self, key: &str) -> bool {
        self.key().is_none_or(|k| k == key)
    }
}

/// 未読・最近を数えるための、会話の 1 件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Entry {
    /// 札の鍵（Project の名前か OTHER）
    pub key: String,
    /// 書かれた時刻（ミリ秒）
    pub at: i64,
    /// 未読に数えるもの（claude の返事・[ccc] の知らせ・フォーム）か
    pub counts: bool,
}

/// 既読の位置（鍵ごとの、読んだ最後の時刻）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct ReadMarks {
    /// 使い始めた時刻（これより前のものは未読にしない）
    since: i64,
    read: BTreeMap<String, i64>,
    #[serde(skip)]
    path: Option<PathBuf>,
}

impl ReadMarks {
    /// 保存した位置を読む。無い・壊れているときは、今から数え始める。
    pub(super) fn load(path: PathBuf, now: i64) -> ReadMarks {
        let mut m: ReadMarks = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let fresh = m.since == 0;
        if fresh {
            m.since = now;
        }
        m.path = Some(path);
        if fresh {
            m.save();
        }
        m
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        if let Ok(s) = serde_json::to_string_pretty(self)
            && let Err(e) = crate::config::write_atomic(path, &s)
        {
            eprintln!("ccc2: 会話の既読の位置を保存できません: {e}");
        }
    }

    fn last(&self, key: &str) -> i64 {
        self.read.get(key).copied().unwrap_or(0).max(self.since)
    }

    /// 鍵の発言を `at` まで読んだ。進んだときだけ保存して true。
    pub(super) fn mark(&mut self, key: &str, at: i64) -> bool {
        if at <= self.last(key) {
            return false;
        }
        self.read.insert(key.to_string(), at);
        self.save();
        true
    }

    /// 鍵ごとの未読の数（未読の無い鍵は入れない）。
    pub(super) fn unread(&self, entries: &[Entry]) -> HashMap<String, usize> {
        let mut out: HashMap<String, usize> = HashMap::new();
        for e in entries {
            if e.counts && e.at > self.last(&e.key) {
                *out.entry(e.key.clone()).or_default() += 1;
            }
        }
        out
    }
}

/// 見ているチップの発言を読んだことにする（「すべて」なら何もしない）。進んだら true。
pub(super) fn mark_seen(marks: &mut ReadMarks, filter: &ChatFilter, entries: &[Entry]) -> bool {
    let Some(key) = filter.key() else {
        return false;
    };
    let last = entries.iter().filter(|e| e.key == key).map(|e| e.at).max();
    last.is_some_and(|at| marks.mark(key, at))
}

/// 並べる Project のチップ（OTHER は入れない）。
/// 直近 `RECENT_MS` に札に出た Project を最後に出た時刻の新しい順に `RECENT_MAX` まで。
/// そのほかに、未読か答え待ちのある Project と、選んでいる Project を必ず入れる。
/// `known`: 登録されている Project の名前（登録に無い名前は並べない）。
pub(super) fn recent_chips(
    entries: &[Entry],
    now: i64,
    unread: &HashMap<String, usize>,
    waiting: &HashMap<String, usize>,
    selected: &ChatFilter,
    known: &[String],
) -> Vec<String> {
    let is_known = |k: &str| known.iter().any(|p| p == k);
    let mut latest: HashMap<&str, i64> = HashMap::new();
    for e in entries {
        if e.key != OTHER && e.at >= now - RECENT_MS && is_known(&e.key) {
            let t = latest.entry(&e.key).or_default();
            *t = (*t).max(e.at);
        }
    }
    let mut recent: Vec<(&str, i64)> = latest.into_iter().collect();
    recent.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    let mut out: Vec<String> = recent
        .into_iter()
        .take(RECENT_MAX)
        .map(|(k, _)| k.to_string())
        .collect();
    // 見落とさないためのもの（Project の一覧の順）
    for p in known {
        let must = unread.get(p).is_some_and(|n| *n > 0)
            || waiting.get(p).is_some_and(|n| *n > 0)
            || *selected == ChatFilter::Project(p.clone());
        if must && !out.contains(p) {
            out.push(p.clone());
        }
    }
    out
}

/// 前に並べた順を保つ（選んでいる間に押そうとした位置が動かないように）。
/// 前にあって今も並べるものは前の順のまま、新しく並べるものは後ろに足す。
pub(super) fn keep_order(prev: &[String], next: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = prev.iter().filter(|p| next.contains(p)).cloned().collect();
    for p in next {
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

/// 札の Project の名前を、登録の名前にそろえる（大文字・小文字は区別しない。登録に無ければそのまま）。
pub(super) fn canonical(name: &str, known: &[String]) -> String {
    known
        .iter()
        .find(|p| p.eq_ignore_ascii_case(name))
        .cloned()
        .unwrap_or_else(|| name.to_string())
}

// ---- 画面 ----------------------------------------------------------------

use super::*;

impl BoardApp {
    /// 登録されている Project の名前（Project の一覧の順）。
    fn project_names(&self) -> Vec<String> {
        self.projects.iter().map(|p| p.name.clone()).collect()
    }

    /// Epic の Project の名前。
    pub(super) fn epic_project_name(&self, epic_id: i64) -> Option<String> {
        let pid = self.epics.iter().find(|e| e.id == epic_id)?.project_id?;
        Some(self.project(pid)?.name.clone())
    }

    /// 会話を読み直したときに、発言ごとの札の鍵を決め直す（chat_topics から）。
    pub(super) fn rebuild_chat_keys(&mut self) {
        let known = self.project_names();
        self.chat_keys = self
            .chat_msgs
            .iter()
            .map(|m| {
                let key = self
                    .chat_topics
                    .get(&m.id)
                    .and_then(|t| t.project.as_deref())
                    .map(|p| canonical(p, &known))
                    .unwrap_or_else(|| OTHER.to_string());
                (m.id, key)
            })
            .collect();
    }

    /// 発言の札の鍵。
    pub(super) fn chat_key(&self, id: i64) -> &str {
        self.chat_keys.get(&id).map_or(OTHER, String::as_str)
    }

    /// フォームの札の鍵: Epic の Project、フォームの Project、出した位置の前の発言の札の順。
    fn form_key(&self, f: &Form, known: &[String]) -> String {
        if let Some(p) = f.epic_id.and_then(|id| self.epic_project_name(id)) {
            return p;
        }
        if let Some(p) = &f.spec.project {
            return canonical(p, known);
        }
        self.chat_msgs
            .iter()
            .rev()
            .find(|m| m.created_at <= f.created_at && m.role != ChatRole::Tool)
            .map(|m| self.chat_key(m.id).to_string())
            .unwrap_or_else(|| OTHER.to_string())
    }

    /// 未読・答え待ち・並べるチップを数え直し、見ているチップを既読にする（Main session の会話の欄を見ているときに）。
    pub(super) fn chat_filter_tick(&mut self, viewing: bool) {
        let known = self.project_names();
        self.form_keys = self
            .forms
            .iter()
            .map(|f| (f.id, self.form_key(f, &known)))
            .collect();
        let mut entries: Vec<Entry> = self
            .chat_msgs
            .iter()
            .map(|m| Entry {
                key: self.chat_key(m.id).to_string(),
                at: m.created_at,
                counts: matches!(m.role, ChatRole::Assistant | ChatRole::Ccc),
            })
            .collect();
        entries.extend(self.forms.iter().map(|f| {
            Entry {
                key: self
                    .form_keys
                    .get(&f.id)
                    .cloned()
                    .unwrap_or_else(|| OTHER.into()),
                at: f.created_at,
                counts: true,
            }
        }));
        // Epic Agent の確認（epic_prompts.rs）: 未読に数え、答え待ちは ?N に足す
        let prompts: Vec<(String, i64, bool)> = self
            .epic_prompts
            .iter()
            .map(|m| {
                (
                    self.epic_prompt_key(m),
                    m.created_at,
                    self.epic_prompt_open(m),
                )
            })
            .collect();
        entries.extend(prompts.iter().map(|(key, at, _)| Entry {
            key: key.clone(),
            at: *at,
            counts: true,
        }));
        let mut waiting: HashMap<String, usize> = HashMap::new();
        for (key, _, open) in &prompts {
            if *open {
                *waiting.entry(key.clone()).or_default() += 1;
            }
        }
        for f in self.forms.iter().filter(|f| f.state == FormState::Open) {
            if let Some(k) = self.form_keys.get(&f.id) {
                *waiting.entry(k.clone()).or_default() += 1;
            }
        }
        for (epic_id, rs) in &self.open_reviews {
            let k = self
                .epic_project_name(*epic_id)
                .unwrap_or_else(|| OTHER.to_string());
            *waiting.entry(k).or_default() += rs.len();
        }
        if viewing {
            mark_seen(&mut self.chat_read, &self.chat_filter, &entries);
        }
        self.chat_unread = self.chat_read.unread(&entries);
        let next = recent_chips(
            &entries,
            ccc2_board::now_ms(),
            &self.chat_unread,
            &waiting,
            &self.chat_filter,
            &known,
        );
        self.chat_chips = keep_order(&self.chat_chips, next);
        self.chat_waiting = waiting;
    }

    /// 絞り込みを変える（並べる順はここで並べ直す）。
    pub(super) fn set_chat_filter(&mut self, f: ChatFilter, cx: &mut Context<Self>) {
        self.chat_more_open = false;
        if self.chat_filter != f {
            self.chat_filter = f;
            self.chat_chips.clear();
            // 並びが変わるので、会話の欄を並べ直して最下段へ
            self.chat_sig = (0, 0, 0, false);
            self.chat_list.scroll_to_end();
        }
        self.notify_chat(cx);
        cx.notify();
    }

    /// 会話の欄の上のチップの列（Main session だけ）。
    pub(super) fn chat_filter_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .px_3()
            .pb_2();
        row = row.child(self.filter_chip("chat-filter-all", "すべて", None, ChatFilter::All, cx));
        for p in &self.chat_chips {
            let color = self
                .projects
                .iter()
                .find(|x| &x.name == p)
                .map(|x| rgb(x.color));
            row = row.child(self.filter_chip(
                &format!("chat-filter-p-{p}"),
                p,
                color,
                ChatFilter::Project(p.clone()),
                cx,
            ));
        }
        row =
            row.child(self.filter_chip("chat-filter-other", "その他", None, ChatFilter::Other, cx));
        let rest: Vec<String> = self
            .project_names()
            .into_iter()
            .filter(|p| !self.chat_chips.contains(p))
            .collect();
        if !rest.is_empty() {
            row = row.child(self.more_projects(rest, cx));
        }
        row.into_any_element()
    }

    /// 1 つのチップ（名前・未読の数・答え待ちの ?N）。
    fn filter_chip(
        &self,
        id: &str,
        label: &str,
        dot: Option<Rgba>,
        f: ChatFilter,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let on = self.chat_filter == f;
        let key = f.key();
        let unread = key
            .and_then(|k| self.chat_unread.get(k))
            .copied()
            .unwrap_or(0);
        let waiting = key
            .and_then(|k| self.chat_waiting.get(k))
            .copied()
            .unwrap_or(0);
        let mut bg = theme::accent();
        bg.a = 0.18;
        div()
            .id(SharedString::from(id.to_string()))
            .flex()
            .items_center()
            .gap_1()
            .flex_shrink_0()
            .px(px(7.))
            .py(px(2.))
            .rounded_md()
            .text_xs()
            .border_1()
            .border_color(if on { theme::accent() } else { theme::border() })
            .when(on, |d| d.bg(bg))
            .cursor_pointer()
            .hover(|d| d.bg(theme::card_hover()))
            .when_some(dot, |d, c| d.child(div().size(px(7.)).rounded_full().bg(c)))
            // 長い Project の名前は幅を限って … で切る（チップが行の幅を超えない）
            .child(
                div()
                    .min_w_0()
                    .max_w(px(200.))
                    .truncate()
                    .when(unread > 0, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .text_color(if on { theme::text() } else { theme::dim() })
                    .child(label.to_string()),
            )
            .when(waiting > 0, |d| {
                d.child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::warn())
                        .child(format!("?{waiting}")),
                )
            })
            .when(unread > 0, |d| {
                d.child(
                    div()
                        .px(px(4.))
                        .rounded_full()
                        .bg(theme::accent())
                        .text_color(super::side::on_color(theme::accent()))
                        .child(unread.to_string()),
                )
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| this.set_chat_filter(f.clone(), cx)))
            .into_any_element()
    }

    /// 「ほか ▾」: 並んでいない Project の一覧（未読の数つき）。
    fn more_projects(&self, rest: Vec<String>, cx: &mut Context<Self>) -> AnyElement {
        let open = self.chat_more_open;
        let mut panel = menu_panel(px(220.)).absolute().top(px(24.)).left_0();
        panel = panel.child(menu_title("ほかの Project で絞り込む"));
        for p in rest {
            let unread = self.chat_unread.get(&p).copied().unwrap_or(0);
            let label = if unread > 0 {
                format!("{p}（未読 {unread}）")
            } else {
                p.clone()
            };
            let f = ChatFilter::Project(p.clone());
            panel = panel.child(
                menu_item(&format!("chat-filter-more-{p}"), label, true)
                    .whitespace_nowrap()
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.set_chat_filter(f.clone(), cx)),
                    ),
            );
        }
        div()
            .relative()
            .flex_shrink_0()
            .child(button(
                "chat-filter-more",
                "ほか ▾",
                if open { theme::accent() } else { theme::dim() },
                cx.listener(|this, _, _, cx| {
                    this.chat_more_open = !this.chat_more_open;
                    cx.notify();
                }),
            ))
            .when(open, |d| {
                d.child(
                    gpui::deferred(panel.on_mouse_down_out(cx.listener(|this, _, _, cx| {
                        this.chat_more_open = false;
                        cx.notify();
                    })))
                    .with_priority(1),
                )
            })
            .into_any_element()
    }

    /// 入力欄の上に出す、送り方の案内（Project で絞り込んでいるときだけ）。
    pub(super) fn chat_send_hint(&self) -> Option<String> {
        match &self.chat_filter {
            ChatFilter::Project(p) => Some(format!(
                "{p} の話題として送信します（タグ [Project: {p}] を付与）"
            )),
            _ => None,
        }
    }

    /// 送る文に、絞り込んでいる Project の札を付ける（「すべて」「その他」では付けない）。
    pub(super) fn with_filter_tag(&self, text: String) -> String {
        match &self.chat_filter {
            // 先頭が `/名前`（skill）なら札はその後ろ（claude が skill として呼べるように。Epic #272）
            ChatFilter::Project(p) => ccc2_board::topic::with_tag(p, &text),
            _ => text,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(key: &str, at: i64, counts: bool) -> Entry {
        Entry {
            key: key.into(),
            at,
            counts,
        }
    }

    fn marks(since: i64) -> (tempfile::TempDir, ReadMarks) {
        let d = tempfile::tempdir().unwrap();
        let m = ReadMarks::load(d.path().join("chat-read.json"), since);
        (d, m)
    }

    /// 既読になるのは、そのチップで見たときだけ。「すべて」やほかのチップで見ても減らない
    #[test]
    fn only_the_selected_chip_marks_read() {
        let (_d, mut m) = marks(100);
        let entries = vec![
            e("web", 50, true),   // 使い始める前: 数えない
            e("web", 110, true),  // 返事
            e("web", 120, false), // 人間の発言・道具: 数えない
            e("ccc", 130, true),
            e(OTHER, 140, true),
        ];
        let n = m.unread(&entries);
        assert_eq!(n.get("web"), Some(&1));
        assert_eq!(n.get("ccc"), Some(&1));
        assert_eq!(n.get(OTHER), Some(&1));

        // 「すべて」で見ても減らない
        assert!(!mark_seen(&mut m, &ChatFilter::All, &entries));
        assert_eq!(m.unread(&entries), n);

        // web で見ると web だけ既読になる
        assert!(mark_seen(
            &mut m,
            &ChatFilter::Project("web".into()),
            &entries
        ));
        let n = m.unread(&entries);
        assert_eq!(n.get("web"), None);
        assert_eq!(n.get("ccc"), Some(&1));
        assert_eq!(n.get(OTHER), Some(&1));

        // 見ている間に来たものも、見ている間は既読になる
        let mut more = entries.clone();
        more.push(e("web", 200, true));
        assert_eq!(m.unread(&more).get("web"), Some(&1));
        assert!(mark_seen(&mut m, &ChatFilter::Project("web".into()), &more));
        assert_eq!(m.unread(&more).get("web"), None);

        // 「その他」も同じ
        assert!(mark_seen(&mut m, &ChatFilter::Other, &more));
        assert_eq!(m.unread(&more).get(OTHER), None);
        assert_eq!(m.unread(&more).get("ccc"), Some(&1));
    }

    /// 既読の位置は保存され、読み直しても同じ。壊れた・無いファイルは今から数え始める
    #[test]
    fn read_marks_are_kept_across_restarts() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("chat-read.json");
        let mut m = ReadMarks::load(path.clone(), 100);
        m.mark("web", 150);
        let again = ReadMarks::load(path.clone(), 999);
        assert_eq!(again.last("web"), 150);
        assert_eq!(again.last("ccc"), 100, "使い始めた時刻は保つ");
        std::fs::write(&path, "{broken").unwrap();
        assert_eq!(ReadMarks::load(path, 500).last("web"), 500);
    }

    #[test]
    fn filter_shows_only_its_key() {
        assert!(ChatFilter::All.shows("web") && ChatFilter::All.shows(OTHER));
        assert!(ChatFilter::Other.shows(OTHER) && !ChatFilter::Other.shows("web"));
        let w = ChatFilter::Project("web".into());
        assert!(w.shows("web") && !w.shows("ccc") && !w.shows(OTHER));
    }

    /// 最近の Project は直近 7 日・新しい順に 5 つまで。未読・答え待ち・選んでいる Project は必ず並べる
    #[test]
    fn recent_chips_pick_recent_and_must_show() {
        let known: Vec<String> = ["a", "b", "c", "d", "e", "f", "g", "old"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let now = RECENT_MS * 2;
        let mut entries: Vec<Entry> = ["a", "b", "c", "d", "e", "f"]
            .iter()
            .enumerate()
            .map(|(i, k)| e(k, now - 1000 + i as i64, false))
            .collect();
        entries.push(e("old", now - RECENT_MS - 1, true));
        entries.push(e("gone", now, true)); // 登録に無い
        entries.push(e(OTHER, now, true));
        let none = HashMap::new();
        let got = recent_chips(&entries, now, &none, &none, &ChatFilter::All, &known);
        assert_eq!(got, vec!["f", "e", "d", "c", "b"]);
        // 未読（古い old）・答え待ち（g）・選んでいる（a）は必ず
        let unread = HashMap::from([("old".to_string(), 1)]);
        let waiting = HashMap::from([("g".to_string(), 1)]);
        let got = recent_chips(
            &entries,
            now,
            &unread,
            &waiting,
            &ChatFilter::Project("a".into()),
            &known,
        );
        assert_eq!(got, vec!["f", "e", "d", "c", "b", "a", "g", "old"]);
    }

    #[test]
    fn order_is_kept_while_selected() {
        let prev = vec!["b".to_string(), "a".to_string()];
        let next = vec!["a".to_string(), "c".to_string(), "b".to_string()];
        assert_eq!(keep_order(&prev, next), vec!["b", "a", "c"]);
        assert_eq!(canonical("WEB", &["web".to_string()]), "web");
        assert_eq!(canonical("zzz", &["web".to_string()]), "zzz");
    }
}

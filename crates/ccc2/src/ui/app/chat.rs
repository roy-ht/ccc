//! 左のパネルの「会話」: Main session・Epic Agent とのやり取りを会話として見せる（specs/ccc2/chat.md 3 章）。
//!
//! - 書き終わったものは会話の履歴（transcript から取り込んだ本文）から
//! - 書いている途中のものは API の中継から一文字ずつ
//! - 選択肢や確認が出ているときは、ボタンで答える欄を出す（TUI の選択画面は記録に載らないため。answer.rs）

use super::chat_filter::{ChatFilter, OTHER};
use super::*;
use crate::ui::image_view;
use crate::ui::markdown::{self, Align, Block, Rich};
use crate::ui::refs::{self, Ref};
use crate::ui::selectable::{CopySelection, SelectAllText, Selection};
use crate::ui::stream::Preview;
use ccc2_board::topic::strip_tag;
use ccc2_board::{Part, SystemKind};
use gpui::{ClipboardItem, CursorStyle, MouseMoveEvent, MouseUpEvent, WeakEntity};
use std::path::PathBuf;
use std::rc::Rc;

/// 書き終わって履歴に取り込まれる前の返答・書いている途中の返答の鍵（履歴の id より後ろに並ぶ）。
const DONE_KEY: i64 = i64::MAX - 1000;
const LIVE_KEY: i64 = i64::MAX - 900;

/// 1 件の発言を分けて描くときの、部分ごとの鍵の幅（発言の鍵は `id * PARTS + 部分の番号`。選ぶ順は鍵の順）。
const PARTS: i64 = 1024;

/// 会話の画面に出す履歴の件数。
const HISTORY: i64 = 300;
/// Main session の会話を読む件数（Project で絞り込んだときに遡る分。chat_filter.rs）。
const MAIN_HISTORY: i64 = 1500;

/// 会話の欄で画像を出すときの、相対パスの起点と読んでよい場所。
pub(super) struct ChatImages {
    base: PathBuf,
    roots: Vec<PathBuf>,
}

impl ChatImages {
    pub(super) fn resolve(&self, s: &str) -> Option<PathBuf> {
        image_view::resolve_in_roots(s, &self.base, &self.roots)
    }

    /// 文から画像のファイルを拾い、読んでよい場所の中の実在するものだけを返す。
    fn find(&self, rich: &[Rich]) -> Vec<PathBuf> {
        let mut out = vec![];
        for r in rich {
            let links: Vec<String> = r.links.iter().map(|(_, u)| u.clone()).collect();
            for s in image_view::find_image_refs(&r.text, &links) {
                if let Some(p) = image_view::resolve_in_roots(&s, &self.base, &self.roots)
                    && !out.contains(&p)
                {
                    out.push(p);
                }
            }
        }
        out
    }
}

/// 最下段とみなす残りの高さ（これ以内なら最下段にいる）。
const FOLLOW_SLACK: Pixels = px(8.);

/// 会話の欄の追いかけ（最下段へ自動でスクロールするか）の状態。
/// - 最下段にいる間は、新しい出力・画像の読み込みなどで高さが変わるたびに最下段へ移る
/// - 人間が上へスクロールしたら追いかけをやめ、読んでいる位置を保つ（新しい出力が来たら「最新へ」を出す）
/// - 人間が下へスクロールして最下段に戻ったら（または「最新へ」を押したら）追いかけを再開する
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ChatFollow {
    pub follow: bool,
    /// 追いかけていない間に新しい出力が来た（「最新へ」を出す）
    pub unseen: bool,
    /// 最後のスクロールが下向きだったか（最下段に戻ったかの判定に使う）
    last_down: bool,
}

impl Default for ChatFollow {
    fn default() -> Self {
        ChatFollow {
            follow: true,
            unseen: false,
            last_down: true,
        }
    }
}

/// `ChatFollow::tick` の結果。
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct FollowAct {
    /// 最下段へ移す
    pub scroll: bool,
    /// 描き直す（「最新へ」の出し入れ）
    pub notify: bool,
}

impl ChatFollow {
    /// 人間のスクロール（`dy` > 0 は上へ）。
    pub fn wheel(&mut self, dy: f32) {
        if dy > 0. {
            self.follow = false;
            self.last_down = false;
        } else if dy < 0. {
            self.last_down = true;
        }
    }

    pub fn resume(&mut self) {
        *self = ChatFollow::default();
    }

    /// 人間が会話の途中の位置へ移った（フォームの番号のボタン）。上へスクロールしたときと同じく追いかけをやめる。
    pub fn hold(&mut self) {
        self.follow = false;
        self.last_down = false;
    }

    /// 定期の読み直しごとに呼ぶ。`at_bottom` は前に描いたときに最下段にいたか。
    pub fn tick(
        &mut self,
        switched: bool,
        changed: bool,
        at_bottom: bool,
        dragging: bool,
    ) -> FollowAct {
        let mut act = FollowAct::default();
        if switched {
            self.resume();
            act.scroll = true;
            act.notify = true;
            return act;
        }
        if !self.follow && at_bottom && self.last_down {
            self.follow = true;
            act.notify = self.unseen;
            self.unseen = false;
        }
        // 文字を選んでいる最中は動かさない（選んだ範囲がずれるため）
        if self.follow {
            act.scroll = !dragging && (changed || !at_bottom);
        } else if changed && !self.unseen {
            self.unseen = true;
            act.notify = true;
        }
        act
    }
}

/// 会話の欄の list の 1 行に描くもの（発言は `chat_msgs` の位置で指す。中身は描くときに読む）。
#[derive(Debug, Clone)]
pub(super) enum Item {
    /// まだ会話が無い
    Empty,
    /// 道具の連続（1 行にまとめる）
    Tools(Vec<String>),
    /// Main session が出したフォーム（`key` は選べる文字の鍵の起点）
    Form { id: i64, key: i64 },
    /// Epic Agent が確認・質問で止まった記録（Task Board のやり取りの番号。epic_prompts.rs）
    EpicPrompt { id: i64 },
    /// claude が差し込んだ知らせ（折りたたむ）
    System { idx: usize },
    /// 人間の文の部分（補足は折りたたむ）
    HumanPart { idx: usize, part: usize },
    /// Main session に届いた Task Board からの知らせ（折りたたむ）
    CccFold { idx: usize },
    /// Main session の claude の応答（話題のラベル付き）
    Reply { idx: usize },
    /// そのほかの発言
    Bubble { idx: usize },
    /// 書き終わったが、まだ履歴に無い返答
    Done,
    /// 書いている途中の返答（`Preview::shown` の位置）
    Live(usize),
}

/// 会話の欄の list に並べているもの。
#[derive(Default)]
pub(crate) struct ChatModel {
    agent: String,
    items: Rc<Vec<Item>>,
    /// 行ごとの鍵と中身の目印（前に並べたものと比べ、変わった行だけ list に測り直させる）
    ids: Vec<(i64, u64)>,
}

/// `chat_items` の結果。
pub(super) struct ChatItems {
    items: Vec<Item>,
    /// 行ごとの鍵と中身の目印
    ids: Vec<(i64, u64)>,
    /// 行ごとのフォーカス（答え待ちのフォームの枠。中の入力欄にフォーカスがあれば、見えなくても描く）
    focus: Vec<Option<gpui::FocusHandle>>,
    /// フォームの番号 → 行の位置
    slots: HashMap<i64, usize>,
}

impl ChatModel {
    /// 新しい並びにする。前の並びと比べ、足した・消した行は list の splice、
    /// 鍵が同じで中身の目印が変わった行は測り直し（remeasure_items）を頼む。
    fn sync(&mut self, agent: &str, c: ChatItems, list: &gpui::ListState) {
        let ChatItems {
            items, ids, focus, ..
        } = c;
        // 見ている位置（一番上の行の鍵と、その行の中の位置）。最下段（行の数の位置）にいるときは覚えない
        let top = list.logical_scroll_top();
        let anchor = (self.agent == agent && top.item_ix < self.ids.len())
            .then(|| (self.ids[top.item_ix].0, top.offset_in_item));
        if self.agent != agent || list.item_count() != self.ids.len() {
            list.splice_focusable(0..list.item_count(), focus);
        } else {
            let mut old = &self.ids[..];
            let mut new = &ids[..];
            // 前の端: 読む範囲（直近の件数）がずれて先頭の行が抜けた・足された分を先に合わせる。
            // 前後の共通の部分だけで比べると、先頭が違うだけで全体を入れ替え、位置が先頭に戻ってしまう
            let mut base = 0;
            if let (Some(o), Some(n)) = (old.first(), new.first())
                && o.0 != n.0
            {
                if let Some(k) = old.iter().position(|x| x.0 == n.0) {
                    list.splice(0..k, 0);
                    old = &old[k..];
                } else if let Some(k) = new.iter().position(|x| x.0 == o.0) {
                    list.splice_focusable(0..0, focus[..k].iter().cloned());
                    new = &new[k..];
                    base = k;
                }
            }
            let head = old
                .iter()
                .zip(new.iter())
                .take_while(|(a, b)| a.0 == b.0)
                .count();
            let tail = old[head..]
                .iter()
                .rev()
                .zip(new[head..].iter().rev())
                .take_while(|(a, b)| a.0 == b.0)
                .count();
            if head + tail < old.len() || head + tail < new.len() {
                list.splice_focusable(
                    base + head..base + old.len() - tail,
                    focus[base + head..base + new.len() - tail].iter().cloned(),
                );
            }
            let changed = |i: usize, j: usize| old[i].1 != new[j].1;
            for i in 0..head {
                if changed(i, i) {
                    list.remeasure_items(base + i..base + i + 1);
                }
            }
            for t in 0..tail {
                let (i, j) = (old.len() - 1 - t, new.len() - 1 - t);
                if changed(i, j) {
                    list.remeasure_items(base + j..base + j + 1);
                }
            }
        }
        // 入れ替えた範囲に見ている行が入ると、list は位置をその範囲の先頭に戻す。
        // 同じ鍵の行が残っていれば、その行の同じ位置に戻す
        if let Some((key, offset_in_item)) = anchor
            && let Some(j) = ids.iter().position(|x| x.0 == key)
        {
            let now = list.logical_scroll_top();
            if now.item_ix != j || now.offset_in_item != offset_in_item {
                list.scroll_to(gpui::ListOffset {
                    item_ix: j,
                    offset_in_item,
                });
            }
        }
        self.agent = agent.to_string();
        self.items = Rc::new(items);
        self.ids = ids;
    }
}

/// 行の中身の目印。
fn hash_of(v: &impl std::hash::Hash) -> u64 {
    use std::hash::{DefaultHasher, Hasher};
    let mut h = DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

/// 書き終わった返答を、履歴に取り込まれるまで見せておく時間。
const DONE_GRACE: Duration = Duration::from_secs(8);

/// 会話の欄の発言の並び（スクロールする部分）を描く view。
///
/// gpui は窓の根の view（BoardApp）を描き直すたびに子の要素もすべて作り直すので、入力欄に 1 文字打つだけで
/// 数百件の発言の Markdown・配置・描画をやり直していた（長い会話で 1 打鍵に 100ms を超える）。
/// ここを cached view にし、描き直すのは BoardApp が `notify_chat` を呼んだときだけにする。
/// 中身は BoardApp の `chat_list` が作る（ボタン・マウスの処理は BoardApp の listener のまま）。
pub(crate) struct ChatPane {
    board: WeakEntity<BoardApp>,
    agent: String,
}

impl Render for ChatPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let agent = self.agent.clone();
        self.board
            .update(cx, |b, cx| b.chat_list(&agent, cx))
            .unwrap_or_else(|_| div().into_any_element())
    }
}

impl BoardApp {
    /// 会話の欄の発言の並びを描き直す（cached view の ChatPane に知らせる）。
    pub(super) fn notify_chat(&self, cx: &mut Context<Self>) {
        for p in self.chat_panes.values() {
            p.update(cx, |_, cx| cx.notify());
        }
    }

    /// 左のパネルで今見ているエージェントの名前。
    pub(super) fn side_agent(&self) -> Option<String> {
        match self.side {
            Side::Main => Some(launch::MAIN.to_string()),
            Side::Agent(id) => Some(format!("epic-{id}")),
            _ => None,
        }
    }

    /// 会話の画面の読み直し（短い間隔で呼ぶ）。変わったときだけ描き直す。
    pub(super) fn chat_tick(&mut self, cx: &mut Context<Self>) {
        let Some(agent) = self.side_agent() else {
            return;
        };
        self.streams.ensure(&agent);
        if !self.chat_panes.contains_key(&agent) {
            let board = cx.weak_entity();
            let pane = cx.new(|_| ChatPane {
                board,
                agent: agent.clone(),
            });
            self.chat_panes.insert(agent.clone(), pane);
        }
        if self.chat.is_none() {
            self.chat = ChatStore::open(&self.paths_dir.join("chat.db")).ok();
        }
        let rev = self.shared.lock().unwrap().chat_rev;
        let switched = self.chat_agent.as_deref() != Some(agent.as_str());
        if switched {
            self.chat_select.clear();
        }
        if switched || rev != self.chat_rev {
            self.chat_rev = rev;
            self.chat_agent = Some(agent.clone());
            // Main session は絞り込みと未読のために多めに読む（「すべて」で並べるのは直近 HISTORY 件）
            let n = if agent == launch::MAIN {
                MAIN_HISTORY
            } else {
                HISTORY
            };
            self.chat_msgs = self
                .chat
                .as_ref()
                .and_then(|c| c.messages(&agent, n).ok())
                .unwrap_or_default();
            self.chat_topics = if agent == launch::MAIN {
                self.reply_topics()
            } else {
                HashMap::new()
            };
            self.rebuild_chat_keys();
            // 訂正のつながり（訂正した元の発言に印を付ける。correction.rs）
            self.chat_corr = if agent == launch::MAIN {
                let human: Vec<(i64, String)> = self
                    .chat_msgs
                    .iter()
                    .filter(|m| m.role == ChatRole::Human)
                    .map(|m| (m.id, human_shown(&m.text)))
                    .collect();
                crate::correction::links(human.iter().map(|(id, t)| (*id, t.as_str())))
            } else {
                Default::default()
            };
        }
        if agent == launch::MAIN {
            // 既読にするのは、会話の欄（TUI でない）が見えているときだけ
            let viewing = !self.show_tui && !self.layout.left_collapsed();
            self.chat_filter_tick(viewing);
        }
        self.preview = self.streams.get(&agent);
        let sig = chat_signature(&self.chat_msgs, &self.preview);
        // 書き終わった返答を履歴に入るまで見せる間（DONE_GRACE）が過ぎたら消す
        let done_live = self
            .preview
            .done
            .as_ref()
            .is_some_and(|(at, _)| at.elapsed() < DONE_GRACE);
        let changed = sig != self.chat_sig || switched || done_live != self.chat_done_live;
        self.chat_done_live = done_live;
        self.chat_sig = sig;
        let l = &self.chat_list;
        // 最下段までの残り（前に描いたときの配置で測る）
        let rest = l.max_offset_for_scrollbar().y + l.scroll_px_offset_for_scrollbar().y;
        let act = self.chat_follow.tick(
            switched,
            changed,
            rest <= FOLLOW_SLACK,
            self.chat_select.is_dragging(),
        );
        if act.scroll {
            self.chat_list.scroll_to_end();
        }
        if changed || act.notify || act.scroll {
            // 会話の欄（cached view）は自分では描き直さないので、ここで頼む（スクロールの位置を変えたときも）
            self.notify_chat(cx);
        }
        if changed || act.notify {
            cx.notify();
        }
        self.forms_sync(cx);
        self.apply_form_jump(cx);
    }

    /// 訂正した・訂正の発言の印（元の発言は取り消し線で薄く、訂正の発言には「訂正」を添える。correction.rs）。
    fn corrected_mark(&self, id: i64, part: usize, bubble: AnyElement) -> AnyElement {
        if part != 0 {
            return bubble;
        }
        let note = |s: &str| {
            div()
                .flex()
                .justify_end()
                .text_size(px(11.))
                .text_color(theme::violet())
                .child(s.to_string())
        };
        if self.chat_corr.corrected_by.contains_key(&id) {
            return div()
                .flex()
                .flex_col()
                .child(note("訂正済み（下の訂正に置き換えました）"))
                .child(div().line_through().opacity(0.55).child(bubble))
                .into_any_element();
        }
        if self.chat_corr.corrects.contains_key(&id) {
            return div()
                .flex()
                .flex_col()
                .child(note("↑ 上の入力の訂正"))
                .child(bubble)
                .into_any_element();
        }
        bubble
    }

    /// Main session の会話の、claude の応答ごとの話題（読み込んだ範囲より前の道具から、最初の対象も決める）。
    fn reply_topics(&self) -> HashMap<i64, ccc2_board::topic::ReplyTopic> {
        use ccc2_board::topic;
        let epic_project = |n: i64| {
            let pid = self.epics.iter().find(|e| e.id == n)?.project_id?;
            Some(self.project(pid)?.name.clone())
        };
        let mut focus = None;
        if let (Some(c), Some(first)) = (&self.chat, self.chat_msgs.first()) {
            let before = c.topics_before(launch::MAIN, first, 20).unwrap_or_default();
            for t in before.iter().rev() {
                topic::apply(&mut focus, t, &epic_project);
            }
        }
        topic::message_topics(&self.chat_msgs, focus, &epic_project)
    }

    /// 応答のラベルの色（Project の色）と、押したときに開く Epic。
    fn topic_label(&self, t: &ccc2_board::topic::ReplyTopic) -> TopicLabel {
        let by_name = |name: &str| {
            self.projects
                .iter()
                .find(|p| p.name.eq_ignore_ascii_case(name))
        };
        let project = t
            .project
            .as_deref()
            .map(|n| (n.to_string(), by_name(n).map(|p| rgb(p.color))));
        let epics = t
            .epics
            .iter()
            .map(|n| {
                let color = self
                    .epics
                    .iter()
                    .find(|e| e.id == *n)
                    .and_then(|e| e.project_id)
                    .and_then(|pid| self.project(pid))
                    .map(|p| rgb(p.color));
                (*n, color)
            })
            .collect();
        TopicLabel { project, epics }
    }

    /// 会話の欄で画像を読んでよい場所（ファイルの読み方の制限。Explorer と同じく作業の場所の中だけ）。
    /// - Main session: Main の作業ディレクトリと、手元の Project・Epic の作業ディレクトリ
    /// - Epic Agent: その Epic の作業ディレクトリ（worktree）と、その Project のディレクトリ
    ///
    /// リモートの Epic は読まない。
    pub(super) fn chat_images(&self, agent: &str) -> Option<ChatImages> {
        let local_projects = || self.projects.iter().filter(|p| !p.is_remote());
        if agent == launch::MAIN {
            let base = PathBuf::from(
                self.account
                    .main_cwd
                    .clone()
                    .unwrap_or_else(|| self.paths_dir.join("main").display().to_string()),
            );
            let mut roots = vec![base.clone()];
            roots.extend(local_projects().map(|p| PathBuf::from(&p.dir)));
            roots.extend(
                self.epics
                    .iter()
                    .filter(|e| e.machine.is_none())
                    .map(|e| PathBuf::from(e.effective_dir())),
            );
            return Some(ChatImages { base, roots });
        }
        let id: i64 = agent.strip_prefix("epic-")?.parse().ok()?;
        let e = self.epic(id)?;
        if e.machine.is_some() {
            return None;
        }
        let base = PathBuf::from(e.effective_dir());
        let mut roots = vec![base.clone()];
        if let Some(p) = local_projects().find(|p| Some(p.id) == e.project_id) {
            roots.push(PathBuf::from(&p.dir));
        }
        Some(ChatImages { base, roots })
    }

    /// 「最新へ」: 最下段へ移り、追いかけを再開する。
    pub(super) fn chat_jump_latest(&mut self, cx: &mut Context<Self>) {
        self.chat_follow.resume();
        self.chat_list.scroll_to_end();
        cx.notify();
    }

    /// 会話の欄に並べるもの（list の 1 行ずつ）と、その目印・フォームの位置を作る。
    /// 発言の中身の解析はしない（描くのは見えている行だけ。`chat_item`）。
    fn chat_items(&self, agent: &str) -> ChatItems {
        let mut items: Vec<(Item, i64, u64)> = vec![];
        // 道具の連続は 1 行にまとめる（鍵は最初の道具の発言）
        let mut tools: Vec<String> = vec![];
        let mut tools_key = 0;
        let flush = |items: &mut Vec<(Item, i64, u64)>, tools: &mut Vec<String>, key: i64| {
            if tools.is_empty() {
                return;
            }
            let sig = hash_of(&*tools);
            items.push((Item::Tools(std::mem::take(tools)), key, sig));
        };
        let fold_ccc = agent == launch::MAIN;
        // Main session は Project で絞り込む（chat_filter.rs）。「すべて」は直近 HISTORY 件だけ並べる
        let filter = fold_ccc.then_some(&self.chat_filter);
        let shows = |key: &str| filter.is_none_or(|f| f.shows(key));
        let skip_before = match filter {
            Some(ChatFilter::All) => self.chat_msgs.len().saturating_sub(HISTORY as usize),
            _ => 0,
        };
        // Main session が出したフォームは、出した時刻の位置に挟む（会話の始まりより前のものは、答え待ちだけ先頭に出す）
        let mut forms: std::collections::VecDeque<&ccc2_board::Form> = if fold_ccc {
            let first = self.chat_msgs.first().map_or(0, |m| m.created_at);
            let mut v: Vec<&ccc2_board::Form> = self
                .forms
                .iter()
                .filter(|f| f.created_at >= first || f.state == ccc2_board::FormState::Open)
                .filter(|f| shows(self.form_keys.get(&f.id).map_or(OTHER, String::as_str)))
                .collect();
            v.sort_by_key(|f| (f.created_at, f.id));
            v.into()
        } else {
            Default::default()
        };
        // Epic Agent の確認（epic_prompts.rs）も、止まった時刻の位置に挟む。
        // 並べている会話より前のものは、答え待ちだけ先頭に出す
        let mut prompts: std::collections::VecDeque<(&Message, bool)> = if fold_ccc {
            let first = self
                .chat_msgs
                .get(skip_before)
                .map_or(i64::MAX, |m| m.created_at);
            self.epic_prompts
                .iter()
                .map(|m| (m, self.epic_prompt_open(m)))
                .filter(|(m, open)| m.created_at >= first || *open)
                .filter(|(m, _)| shows(&self.epic_prompt_key(m)))
                .collect()
        } else {
            Default::default()
        };
        let mut put_prompts = |items: &mut Vec<(Item, i64, u64)>,
                               tools: &mut Vec<String>,
                               tools_key: i64,
                               before: Option<i64>| {
            while let Some(&(m, open)) = prompts
                .front()
                .filter(|(m, _)| before.is_none_or(|t| m.created_at < t))
            {
                prompts.pop_front();
                flush(items, tools, tools_key);
                items.push((
                    Item::EpicPrompt { id: m.id },
                    // 答え待ちかどうかで別の行にする（答える欄の入力欄のフォーカスを list に渡し直すため）
                    epic_prompts::PROMPT_KEY_BASE - 2 * m.id - open as i64,
                    self.epic_prompt_sig(m, open),
                ));
            }
        };
        let mut slots = HashMap::new();
        let mut put_forms = |items: &mut Vec<(Item, i64, u64)>,
                             tools: &mut Vec<String>,
                             tools_key: i64,
                             before: Option<i64>,
                             key: i64| {
            let mut n = 0;
            while let Some(f) = forms
                .front()
                .filter(|f| before.is_none_or(|t| f.created_at < t))
            {
                let f = *f;
                forms.pop_front();
                flush(items, tools, tools_key);
                n += 1;
                slots.insert(f.id, items.len());
                let sig = hash_of(&(
                    format!("{:?}", f.state),
                    self.form_drafts.contains_key(&f.id),
                ));
                items.push((
                    Item::Form {
                        id: f.id,
                        key: key + 500 + n * 100,
                    },
                    // フォームの行の鍵は発言と重ならないよう負にする。答える途中の状態（入力欄とフォーカス）が
                    // できた・消えたときは別の行として入れ替える（list にフォーカスを渡し直すため）
                    -2 * f.id - 1 - self.form_drafts.contains_key(&f.id) as i64,
                    sig,
                ));
            }
        };
        let mut prev_key = 0;
        for (idx, m) in self.chat_msgs.iter().enumerate() {
            put_prompts(&mut items, &mut tools, tools_key, Some(m.created_at));
            put_forms(
                &mut items,
                &mut tools,
                tools_key,
                Some(m.created_at),
                prev_key,
            );
            prev_key = m.id * PARTS;
            if fold_ccc && (idx < skip_before || !shows(self.chat_key(m.id))) {
                continue;
            }
            if m.role == ChatRole::Tool {
                // 道具の結果から話題の材料だけを残した行（名前が無い）は出さない
                if !m.text.is_empty() {
                    if tools.is_empty() {
                        tools_key = m.id * PARTS;
                    }
                    tools.push(m.text.clone());
                }
                continue;
            }
            flush(&mut items, &mut tools, tools_key);
            let key = m.id * PARTS;
            let open = |k: i64| self.chat_open.contains(&k) as u64;
            match m.role {
                ChatRole::System(_) => items.push((Item::System { idx }, key, open(key))),
                // 人間の文に混ざった補足は、その部分だけを折りたたむ
                ChatRole::Human => {
                    let shown = human_shown(&m.text);
                    let n = ccc2_board::split_reminders(&shown).len();
                    // 訂正の印が付いた・外れたときも描き直す（corrected_mark）
                    let corr = (self.chat_corr.corrected_by.contains_key(&m.id) as u64) << 1
                        | (self.chat_corr.corrects.contains_key(&m.id) as u64) << 2;
                    for part in 0..n {
                        let k = key + (part as i64).min(PARTS - 1);
                        // ホワイトボードの依頼の折りたたみ（鍵は board_fold_key）を開け閉めしたときも描き直す
                        let board = open(board_fold_key(k)) << 3;
                        items.push((Item::HumanPart { idx, part }, k, open(k) | corr | board));
                    }
                }
                ChatRole::Ccc if fold_ccc => items.push((Item::CccFold { idx }, key, open(key))),
                ChatRole::Assistant if fold_ccc => {
                    let label = self
                        .chat_topics
                        .get(&m.id)
                        .map(|t| (t.project.clone(), t.epics.clone()));
                    items.push((Item::Reply { idx }, key, hash_of(&label)))
                }
                _ => items.push((Item::Bubble { idx }, key, open(board_fold_key(key)))),
            }
        }
        put_prompts(&mut items, &mut tools, tools_key, None);
        put_forms(&mut items, &mut tools, tools_key, None, prev_key);
        flush(&mut items, &mut tools, tools_key);
        // 書いている途中・書き終わったばかりの返答は、今のターン（最後の発言）の札で絞り込む
        let live_shown = self
            .chat_msgs
            .last()
            .is_none_or(|m| shows(self.chat_key(m.id)));
        // 書き終わったが、まだ履歴に無い返答
        if let Some((at, text)) = &self.preview.done
            && live_shown
            && at.elapsed() < DONE_GRACE
            && !self
                .chat_msgs
                .iter()
                .rev()
                .take(5)
                .any(|m| m.role == ChatRole::Assistant && m.text.trim() == text.trim())
        {
            items.push((Item::Done, DONE_KEY, hash_of(text)));
        }
        for (n, l) in self.preview.shown().into_iter().enumerate() {
            if !live_shown {
                break;
            }
            let sig = hash_of(&(l.text.len(), l.thinking.len(), l.tools.len()));
            items.push((Item::Live(n), LIVE_KEY + n as i64, sig));
        }
        if items.is_empty() {
            let sig = hash_of(&format!("{:?}", filter));
            items.push((Item::Empty, i64::MIN, sig));
        }
        let ids = items.iter().map(|(_, k, s)| (*k, *s)).collect();
        let focus = items
            .iter()
            .map(|(i, ..)| match i {
                Item::Form { id, .. } => self.form_drafts.get(id).map(|d| d.focus.clone()),
                _ => None,
            })
            .collect();
        ChatItems {
            items: items.into_iter().map(|(i, ..)| i).collect(),
            ids,
            focus,
            slots,
        }
    }

    /// 会話の欄の発言の並び（スクロールする部分）。ChatPane（cached view）が描く。
    /// 並びは gpui の list で、描くのは見えている行（と前後の少し）だけ。行の高さは list が覚えておき、
    /// 中身が変わった行だけ測り直す（`ChatModel::sync`）。
    pub(super) fn chat_list(&self, agent: &str, cx: &mut Context<Self>) -> AnyElement {
        self.chat_select.begin();
        let mut c = self.chat_items(agent);
        *self.form_slots.borrow_mut() = std::mem::take(&mut c.slots);
        self.chat_model.borrow_mut().sync(agent, c, &self.chat_list);
        let board = cx.weak_entity();
        let rows = gpui::list(self.chat_list.clone(), move |ix, _window, cx| {
            board
                .update(cx, |b, cx| b.chat_item(ix, cx))
                .unwrap_or_else(|_| div().into_any_element())
        })
        .size_full()
        .pb_2();
        div()
            .id(SharedString::from(format!("chat-{agent}")))
            .size_full()
            .on_scroll_wheel(cx.listener(|this, e: &gpui::ScrollWheelEvent, window, _| {
                let dy = e.delta.pixel_delta(window.line_height()).y;
                this.chat_follow.wheel(f32::from(dy));
            }))
            // 文字をマウスで選んで ⌘C でコピーする（gpui の文字には選ぶ仕組みが無いため自前）
            .track_focus(&self.chat_focus)
            .key_context("Selectable")
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(|this, _: &CopySelection, _, cx| this.copy_chat_selection(cx)))
            .on_action(cx.listener(|this, _: &SelectAllText, _, cx| {
                this.chat_declare_all(cx);
                this.chat_select.select_all();
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    window.focus(&this.chat_focus, cx);
                    this.chat_select.mouse_down(e.position, e.modifiers.shift);
                    cx.notify();
                }),
            )
            // エージェントの応答の文を選んで、その上を右クリックしたときだけメニュー（返答する・コピー）を出す。
            // それ以外の右クリックは今まで通り何もしない
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    this.chat_reply_menu(e.position, window, cx);
                }),
            )
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                if this.chat_select.mouse_move(e.position) {
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, e: &MouseUpEvent, _, cx| {
                    if let Some(url) = this.chat_select.mouse_up(e.position) {
                        this.follow_link(&url, cx);
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, e: &MouseUpEvent, _, _| {
                    this.chat_select.mouse_up(e.position);
                }),
            )
            .child(rows)
            .into_any_element()
    }

    /// 会話の欄の list の `ix` 番目の行を描く（見えている行だけ呼ばれる）。
    fn chat_item(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let (items, agent) = {
            let m = self.chat_model.borrow();
            (m.items.clone(), m.agent.clone())
        };
        let Some(item) = items.get(ix) else {
            return div().into_any_element();
        };
        let sel = &self.chat_select;
        let known = self.ref_known();
        let known: &dyn Fn(Ref) -> bool = &known;
        let msg = |idx: usize| self.chat_msgs.get(idx);
        let el: AnyElement = match item {
            Item::Empty => div()
                .text_xs()
                .text_color(theme::dim())
                .child(match (&self.chat_filter, agent == launch::MAIN) {
                    (ChatFilter::Project(p), true) => format!(
                        "{p} の会話はまだありません（ここで書くと {p} の話として Main session に送ります）"
                    ),
                    (ChatFilter::Other, true) => {
                        "Project 未指定の会話はまだありません".to_string()
                    }
                    _ => "まだ会話がありません（claude が話し始めると、ここに並びます）".to_string(),
                })
                .into_any_element(),
            Item::Tools(t) => tool_line(t),
            Item::Form { id, key } => match self.forms.iter().find(|f| f.id == *id) {
                Some(f) => {
                    let c = forms::FormCtx {
                        sel,
                        known,
                        key: *key,
                    };
                    self.form_card(f, &c, cx)
                }
                None => div().into_any_element(),
            },
            Item::EpicPrompt { id } => self.epic_prompt_row(*id, cx),
            Item::System { idx } => match msg(*idx) {
                Some(m) => {
                    let ChatRole::System(kind) = m.role else {
                        return div().into_any_element();
                    };
                    self.system_fold(
                        sel,
                        known,
                        m.id * PARTS,
                        kind,
                        &m.text,
                        Some(m.created_at),
                        cx,
                    )
                }
                None => div().into_any_element(),
            },
            Item::HumanPart { idx, part } => {
                let Some(m) = msg(*idx) else {
                    return div().into_any_element();
                };
                let images = self.chat_images(&agent);
                let key = m.id * PARTS + (*part as i64).min(PARTS - 1);
                let at = Some(m.created_at);
                let shown = human_shown(&m.text);
                match ccc2_board::split_reminders(&shown).into_iter().nth(*part) {
                    Some(Part::Text(t)) => {
                        let b = self.board_ask_or_bubble(
                            sel,
                            known,
                            images.as_ref(),
                            key,
                            m.role,
                            t,
                            at,
                            cx,
                        );
                        self.corrected_mark(m.id, *part, b)
                    }
                    Some(Part::System(kind, t)) => {
                        self.system_fold(sel, known, key, kind, t, at, cx)
                    }
                    None => div().into_any_element(),
                }
            }
            Item::CccFold { idx } => match msg(*idx) {
                Some(m) => self.fold(
                    sel,
                    known,
                    m.id * PARTS,
                    Fold {
                        title: ccc_fold_title(&strip_tag(&m.text)),
                        color: theme::dim(),
                        body: FoldBody::Markdown,
                    },
                    &strip_tag(&m.text),
                    Some(m.created_at),
                    cx,
                ),
                None => div().into_any_element(),
            },
            Item::Reply { idx } => match msg(*idx) {
                Some(m) => {
                    let images = self.chat_images(&agent);
                    let label = self.chat_topics.get(&m.id).map(|t| self.topic_label(t));
                    reply_bubble(
                        sel,
                        known,
                        images.as_ref(),
                        m.id * PARTS,
                        &m.text,
                        Some(m.created_at),
                        label.as_ref(),
                        cx,
                    )
                }
                None => div().into_any_element(),
            },
            Item::Bubble { idx } => match msg(*idx) {
                Some(m) => {
                    let images = self.chat_images(&agent);
                    // Epic Agent の会話では、人間からの指示は [ccc] の発言として並ぶ
                    self.board_ask_or_bubble(
                        sel,
                        known,
                        images.as_ref(),
                        m.id * PARTS,
                        m.role,
                        &m.text,
                        Some(m.created_at),
                        cx,
                    )
                }
                None => div().into_any_element(),
            },
            Item::Done => match &self.preview.done {
                Some((_, text)) => {
                    let images = self.chat_images(&agent);
                    bubble(
                        sel,
                        known,
                        images.as_ref(),
                        DONE_KEY,
                        ChatRole::Assistant,
                        text,
                        None,
                        cx,
                    )
                }
                None => div().into_any_element(),
            },
            Item::Live(n) => match self.preview.shown().get(*n) {
                Some(l) => {
                    let mut col = div().flex().flex_col().gap_2();
                    if !l.tools.is_empty() && l.text.is_empty() {
                        col = col.child(tool_line(&l.tools));
                    }
                    if !l.thinking.is_empty() && l.text.is_empty() {
                        col = col.child(
                            div()
                                .text_xs()
                                .italic()
                                .text_color(theme::muted())
                                .child(format!("考えています… {}", tail_chars(&l.thinking, 160))),
                        );
                    }
                    if !l.text.is_empty() {
                        col = col.child(writing_bubble(
                            sel,
                            known,
                            LIVE_KEY + *n as i64,
                            &l.text,
                            cx,
                        ));
                    }
                    col.into_any_element()
                }
                None => div().into_any_element(),
            },
        };
        // 行と行の間・欄の左右の余白（list には間の指定が無いので、行ごとに付ける）
        div().w_full().px_2().pt_2().child(el).into_any_element()
    }

    /// 会話の欄の、見えていない行の文字も選べる文字の一覧に足す（すべて選ぶ・コピー・返答する の前に呼ぶ）。
    /// 見えている行は描いた形のまま残す。
    pub(super) fn chat_declare_all(&self, cx: &mut Context<Self>) {
        let n = self.chat_model.borrow().items.len();
        self.chat_select.declare(|| {
            for ix in 0..n {
                let _ = self.chat_item(ix, cx);
            }
        });
    }

    /// 会話の欄（TUI の画面の代わりに出す）。
    pub(super) fn chat_view(&self, agent: &str, cx: &mut Context<Self>) -> AnyElement {
        let notice = self.relay_notice(agent);
        let prefix = if agent == launch::MAIN {
            "main-chat"
        } else {
            "agent-chat"
        };
        let epic_id = agent.strip_prefix("epic-").and_then(|n| n.parse().ok());
        let card = self.prompt_card(agent, epic_id, prefix, cx);
        div()
            .flex()
            .flex_col()
            .size_full()
            .rounded_md()
            .bg(theme::input_bg())
            .border_1()
            .border_color(theme::border())
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    // 発言の並びは cached view（ChatPane）で描く。まだ用意していなければ（切り替えた直後）その場で描く
                    .child(match self.chat_panes.get(agent) {
                        Some(p) => p
                            .clone()
                            .cached(gpui::StyleRefinement::default().size_full())
                            .into_any_element(),
                        None => self.chat_list(agent, cx),
                    })
                    // 上へスクロールしている間に新しい出力が来たら「最新へ」を出す
                    .when(self.chat_follow.unseen, |d| {
                        d.child(
                            div()
                                .absolute()
                                .bottom(px(8.))
                                .right(px(12.))
                                .rounded_md()
                                .bg(theme::input_bg())
                                .shadow_md()
                                .child(button(
                                    &format!("{prefix}-latest"),
                                    "↓ 最新へ",
                                    theme::accent(),
                                    cx.listener(|this, _, _, cx| this.chat_jump_latest(cx)),
                                )),
                        )
                    }),
            )
            // 答え待ちのフォームへ飛ぶ番号のボタン（会話の欄の左下。会話の文に重ならないよう欄の下に置く。forms.rs）
            .when_some(self.form_links(cx), |d, l| {
                d.child(
                    div()
                        .flex()
                        .px_2()
                        .py_1()
                        .border_t_1()
                        .border_color(theme::border())
                        .child(l),
                )
            })
            .when_some(notice, |d, n| {
                d.child(
                    div()
                        .px_2()
                        .py_1()
                        .text_xs()
                        .text_color(theme::muted())
                        .child(n),
                )
            })
            .when_some(card, |d, c| {
                // 選択肢・確認の画面は記録に載らないので、答える欄を会話の下に出す（answer.rs）
                // 長い質問でも会話の欄が潰れないよう、高さをウィンドウの半分までに抑える。足りないときは枠の中の文だけがスクロールし、
                // 答える操作は枠の下に常に見える（answer.rs の prompt_card）
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .max_h(self.prompt_max_h())
                        .p_2()
                        .border_t_1()
                        .border_color(theme::warn())
                        .child(c),
                )
            })
            .into_any_element()
    }

    /// claude が差し込んだ知らせ（「システム」）。初めは閉じて種類の見出しだけを出し、押すと中身を開く。
    #[allow(clippy::too_many_arguments)]
    fn system_fold(
        &self,
        sel: &Selection,
        known: &dyn Fn(Ref) -> bool,
        key: i64,
        kind: SystemKind,
        text: &str,
        at: Option<i64>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let fold = Fold {
            title: format!("システム: {}", kind.title()),
            color: theme::violet(),
            body: match kind {
                // 要約は Markdown で書かれている
                SystemKind::Summary => FoldBody::Markdown,
                // タグの並び（XML）は行を崩さずにそのまま出す
                SystemKind::TaskNotice | SystemKind::Reminder => FoldBody::Plain,
            },
        };
        self.fold(sel, known, key, fold, text, at, cx)
    }

    /// 発言の吹き出し。ホワイトボードの「頼む」の文なら、from と description だけを見せ、
    /// 残り（window・selected など）は閉じた折りたたみにする（表示だけ。Agent への入力・記録・検索は全文のまま）。
    #[allow(clippy::too_many_arguments)]
    fn board_ask_or_bubble(
        &self,
        sel: &Selection,
        known: &dyn Fn(Ref) -> bool,
        images: Option<&ChatImages>,
        key: i64,
        role: ChatRole,
        text: &str,
        at: Option<i64>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(d) = crate::ui::whiteboard::ask_display(text) else {
            return bubble(sel, known, images, key, role, text, at, cx);
        };
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(bubble(sel, known, images, key, role, &d.shown, at, cx))
            .child(self.fold(
                sel,
                known,
                board_fold_key(key),
                Fold {
                    title: d.title,
                    color: theme::dim(),
                    body: FoldBody::Plain,
                },
                &d.folded,
                None,
                cx,
            ))
            .into_any_element()
    }

    /// 折りたたむ発言（「システム」・Task Board からの知らせ）。初めは閉じて見出しの 1 行だけを出し、押すと中身を開く。
    /// 閉じている間の中身は選べない（⌘A・⌘C の対象にしない）が、「コピー」でいつでも全文を写せる。
    /// 開いているかは `chat_open` に鍵（`id * PARTS + 部分の番号`）で覚える。
    #[allow(clippy::too_many_arguments)]
    fn fold(
        &self,
        sel: &Selection,
        known: &dyn Fn(Ref) -> bool,
        key: i64,
        fold: Fold,
        text: &str,
        at: Option<i64>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self.chat_open.contains(&key);
        let head = div()
            .id(SharedString::from(format!("system-fold-{key}")))
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_2()
            .cursor_pointer()
            .child(
                div()
                    .text_color(theme::muted())
                    .child(if open { "▾" } else { "▸" }),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(fold.color)
                    .child(fold.title),
            )
            .when_some(at.filter(|t| *t > 0), |d, t| {
                d.child(div().text_color(theme::muted()).child(ago(t)))
            })
            // 押しても文字の選択を始めない
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.chat_open.remove(&key) {
                    this.chat_open.insert(key);
                }
                cx.notify();
            }));
        let body = open.then(|| match fold.body {
            FoldBody::Markdown => markdown_view(sel, known, None, key, text, cx),
            FoldBody::Plain => div()
                .font_family(theme::mono())
                .text_size(px(12.))
                .line_height(px(17.))
                .child(sel.text((key, 1), &Rich::plain(text), "\n\n", ""))
                .into_any_element(),
        });
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .px_2()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .child(head)
                    .child(copy_link(
                        format!("copy-msg-{key}"),
                        "コピー",
                        text.to_string(),
                        cx,
                    )),
            )
            .when_some(body, |d, b| {
                d.child(
                    div()
                        .pt_1()
                        .border_t_1()
                        .border_color(theme::border())
                        .text_sm()
                        .child(b),
                )
            })
            .into_any_element()
    }

    /// 画面確認用: 会話の欄の「システム」の知らせと、Main session の Task Board からの知らせをすべて開く・閉じる。
    pub(super) fn toggle_all_system_folds(&mut self, open: bool, cx: &mut Context<Self>) {
        self.chat_open.clear();
        if open {
            let fold_ccc = self.chat_agent.as_deref() == Some(launch::MAIN);
            for m in &self.chat_msgs {
                let key = m.id * PARTS;
                match m.role {
                    ChatRole::Ccc if !fold_ccc => {}
                    ChatRole::System(_) | ChatRole::Ccc => {
                        self.chat_open.insert(key);
                    }
                    ChatRole::Human => {
                        let shown = ccc2_board::strip_pasted_tags(&m.text);
                        for (i, p) in ccc2_board::split_reminders(&shown).into_iter().enumerate() {
                            if matches!(p, Part::System(..)) {
                                self.chat_open.insert(key + (i as i64).min(PARTS - 1));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        cx.notify();
    }

    /// 会話の欄の右クリック。エージェントの応答の文を選んでいて、その上を押したときだけ
    /// 「返答する」の入ったメニューを開く。開いたら true。
    pub(super) fn chat_reply_menu(
        &mut self,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // Task の行などが自分のメニューを開いているときは、そちらを出す
        if self.menu.is_some() || !self.chat_select.over_selection(at) {
            return false;
        }
        // 選んだ範囲が見えていない行にかかっていても、そこまで含めて確かめる
        self.chat_declare_all(cx);
        let keys = self.chat_select.selected_key_list();
        let role_of = |id: i64| self.chat_msgs.iter().find(|m| m.id == id).map(|m| m.role);
        if keys.is_empty() || !keys.iter().all(|k| is_reply_key(k.0, &role_of)) {
            return false;
        }
        window.focus(&self.chat_focus, cx);
        self.text_menu = Some((text_select::TextArea::Chat, at));
        cx.notify();
        true
    }

    /// 「返答する」: 選んでいる文を引用の形（`> `）にして、今の会話の相手への入力欄の末尾に足す（送りはしない）。
    pub(super) fn reply_to_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.text_menu = None;
        self.chat_declare_all(cx);
        let Some(quote) = self
            .chat_select
            .selected_text()
            .and_then(|t| quote::reply_quote(&t))
        else {
            cx.notify();
            return;
        };
        let input = match self.side {
            Side::Agent(_) => self.agent_input.clone(),
            _ => self.main_input.clone(),
        };
        input.update(cx, |i, cx| {
            let joined = quote::append_reply_quote(&i.text(), &quote);
            i.set_text(&joined, cx)
        });
        let fh = input.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
        self.flash("引用を入力欄に入れました。続けて返事を書いてください");
        cx.notify();
    }

    /// 会話の欄で選んでいる文字をクリップボードへ。
    fn copy_chat_selection(&mut self, cx: &mut Context<Self>) {
        self.chat_declare_all(cx);
        if let Some(t) = self.chat_select.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(t));
            self.flash("コピーしました");
            cx.notify();
        }
    }

    /// 中継が無効なら、その理由（一文字ずつの表示が出ない）。
    fn relay_notice(&self, agent: &str) -> Option<String> {
        if !self.agents.get(agent).is_some_and(|a| a.live) {
            return None;
        }
        match crate::relay_exec::RelayState::read(&self.paths_dir, agent) {
            Some(s) if !s.enabled => Some(format!(
                "一文字ずつの表示は無効です（{}）。書き終わった返答だけが出ます",
                s.reason.unwrap_or_default()
            )),
            None if !self.preview.connected => {
                Some("中継につながっていません。書き終わった返答だけが出ます".into())
            }
            _ => None,
        }
    }
}

/// ホワイトボードの依頼の折りたたみの鍵（人間の文の部分の鍵 `k` と重ならないよう負にする）。
fn board_fold_key(k: i64) -> i64 {
    -k - 1
}

/// 折りたたむ発言の見出しと中身の描き方。
struct Fold {
    /// 閉じているときに出す 1 行
    title: String,
    color: gpui::Rgba,
    body: FoldBody,
}

/// 開いたときの中身の描き方。
enum FoldBody {
    /// Markdown として整形する
    Markdown,
    /// 行を崩さずに等幅でそのまま出す
    Plain,
}

/// 折りたたんだ Task Board からの知らせの見出しの長さの上限（文字数）。
const CCC_TITLE_MAX: usize = 80;

/// 知らせの 1 行から拾う種類の語と、見出しに出す名前（長い語を先に。同じ位置で始まるときは先のものを使う）。
const CCC_KINDS: &[(&str, &str)] = &[
    ("完了の報告", "完了の報告"),
    ("人間からの質問", "質問"),
    ("人間の判断", "人間の判断"),
    ("要判断", "要判断"),
    ("レビュー依頼", "レビュー依頼"),
    ("成果のマージ", "マージ"),
    ("相談", "相談"),
    ("失敗", "失敗"),
    ("Change", "Change"),
    ("Bundle", "Bundle"),
    ("完了", "完了"),
];

/// `[ccc]` で始まる Task Board からの知らせを、折りたたんだときの 1 行の見出しにする。
///
/// 画面に出す人間の文（入力の頭の札と、貼り付けの印を外す）。
pub(super) fn human_shown(text: &str) -> String {
    ccc2_board::strip_pasted_tags(&strip_tag(text)).into_owned()
}

/// 知らせの細かい形（orchestrator/notify.rs の compose_notification）に頼りすぎないよう、次だけを見る。
/// - 先頭行に「Task Board からの知らせ」があれば一覧とみなし、件数は先頭行の「（N 件）」から（無ければ「- 」の行の数）。
///   「- 」で始まる各行から、種類の語（`CCC_KINDS`）と最初の「Epic #N」（無ければ最初の「#N」）を拾って並べる。
///   Epic などの題名（「」の中）は種類の語を探す対象にしない。
/// - 一覧の形でないもの（決まりごとの変更・1 件だけの知らせなど）は、先頭行から `[ccc]` を除いたもの。
///
/// 長すぎるときは `CCC_TITLE_MAX` 文字で切る。
fn ccc_fold_title(text: &str) -> String {
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let first = lines.next().unwrap_or("");
    let first = first.strip_prefix("[ccc]").unwrap_or(first).trim();
    let title = if first.contains("Task Board からの知らせ")
        || first.contains("Task Board からの通知")
    {
        let items: Vec<String> = lines
            .filter_map(|l| l.strip_prefix("- ").or_else(|| l.strip_prefix("-")))
            .map(ccc_item_label)
            .collect();
        let count = count_in(first).unwrap_or(items.len());
        let head = format!("Task Board からの通知（{count} 件）");
        if items.is_empty() {
            head
        } else {
            format!("{head}: {}", items.join("・"))
        }
    } else if first.is_empty() {
        "Task Board からの通知".to_string()
    } else {
        first.to_string()
    };
    clip_chars(&title, CCC_TITLE_MAX)
}

/// 一覧の 1 行の短い名前（例「完了の報告 #12」「相談 #14」）。種類も番号も分からなければ「知らせ」。
fn ccc_item_label(line: &str) -> String {
    let plain = without_quoted(line);
    let kind = CCC_KINDS
        .iter()
        .filter_map(|(word, label)| plain.find(word).map(|at| (at, *label)))
        .min_by_key(|(at, _)| *at)
        .map(|(_, label)| label);
    let num = first_number_after(&plain, "Epic #").or_else(|| first_number_after(&plain, "#"));
    match (kind, num) {
        (Some(k), Some(n)) => format!("{k} #{n}"),
        (Some(k), None) => k.to_string(),
        (None, Some(n)) => format!("#{n}"),
        (None, None) => "通知".to_string(),
    }
}

/// 「」で囲まれた部分（題名など）を除く。閉じていなければ、そこから後ろを除く。
fn without_quoted(s: &str) -> String {
    let mut out = String::new();
    let mut depth = 0usize;
    for c in s.chars() {
        match c {
            '「' => depth += 1,
            '」' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out
}

/// `pat` の直後に数字が続く最初の箇所の数字。
fn first_number_after(s: &str, pat: &str) -> Option<u64> {
    s.match_indices(pat).find_map(|(i, _)| {
        let digits: String = s[i + pat.len()..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        digits.parse().ok()
    })
}

/// 「（N 件）」の N。
fn count_in(s: &str) -> Option<usize> {
    s.match_indices('（').find_map(|(i, _)| {
        let rest = s[i + '（'.len_utf8()..].trim_start();
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        let after = rest[digits.len()..].trim_start();
        after
            .starts_with('件')
            .then(|| digits.parse().ok())
            .flatten()
    })
}

/// `max` 文字を超えるときは切って「…」を付ける。
fn clip_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let head: String = s.chars().take(max.saturating_sub(1)).collect();
    format!("{head}…")
}

/// 描き直しが要るかの目安（件数・最後の id・書いている途中の文字数）。
fn chat_signature(msgs: &[ChatMessage], p: &Preview) -> (usize, i64, usize, bool) {
    let live: usize = p
        .active
        .values()
        .map(|l| l.text.len() + l.thinking.len() + l.tools.len())
        .sum();
    (
        msgs.len(),
        msgs.last().map_or(0, |m| m.id),
        live,
        p.done.is_some(),
    )
}

fn tail_chars(s: &str, n: usize) -> String {
    let v: Vec<char> = s.chars().collect();
    let start = v.len().saturating_sub(n);
    let t: String = v[start..].iter().collect();
    t.replace('\n', " ")
}

/// 選べる文字のまとまりの鍵（発言の鍵）が、エージェント（claude）の応答のものか。
/// 書き終わって履歴に取り込まれる前の返答・書いている途中の返答も応答とみなす。
fn is_reply_key(key: i64, role_of: &dyn Fn(i64) -> Option<ChatRole>) -> bool {
    key >= DONE_KEY || role_of(key.div_euclid(PARTS)) == Some(ChatRole::Assistant)
}

fn tool_line(tools: &[String]) -> AnyElement {
    // フォームを出すツールは、会話にフォームそのものが出るので名前を並べない
    let shown: Vec<&str> = tools
        .iter()
        .map(String::as_str)
        .filter(|t| *t != "mcp__ccc2__form")
        .collect();
    if shown.is_empty() {
        return div().into_any_element();
    }
    div()
        .text_xs()
        .text_color(theme::muted())
        .child(format!("🔧 {}", shown.join(" · ")))
        .into_any_element()
}

/// 発言の吹き出し。本文は Markdown として整形し、文字はマウスで選べる。
#[allow(clippy::too_many_arguments)]
fn bubble(
    sel: &Selection,
    known: &dyn Fn(Ref) -> bool,
    images: Option<&ChatImages>,
    key: i64,
    role: ChatRole,
    text: &str,
    at: Option<i64>,
    cx: &mut Context<BoardApp>,
) -> AnyElement {
    let (who, color, right) = match role {
        ChatRole::Human => ("あなた", theme::accent(), true),
        ChatRole::Ccc => ("ccc2", theme::dim(), true),
        ChatRole::Assistant => ("claude", theme::ok(), false),
        ChatRole::Tool => ("ツール", theme::dim(), false),
        ChatRole::System(_) => ("システム", theme::violet(), false),
    };
    let mut bg = color;
    bg.a = if role == ChatRole::Assistant {
        0.0
    } else {
        0.12
    };
    let raw = text.to_string();
    div()
        .flex()
        .when(right, |d| d.justify_end())
        .child(
            div()
                .max_w(gpui::relative(0.92))
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .px_2()
                .py_1()
                .rounded_md()
                .bg(bg)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_xs()
                        .child(div().text_color(color).child(who))
                        .when_some(at.filter(|t| *t > 0), |d, t| {
                            d.child(div().text_color(theme::muted()).child(ago(t)))
                        })
                        .child(copy_link(format!("copy-msg-{key}"), "コピー", raw, cx)),
                )
                .child(
                    div()
                        .text_sm()
                        .when(role == ChatRole::Ccc, |d| d.text_color(theme::dim()))
                        .child(markdown_view(sel, known, images, key, text, cx)),
                ),
        )
        .into_any_element()
}

/// claude の応答の話題のラベル（色は Project の色。Project が見つからなければ None）。
pub(super) struct TopicLabel {
    project: Option<(String, Option<Rgba>)>,
    epics: Vec<(i64, Option<Rgba>)>,
}

impl TopicLabel {
    /// 応答の左端の線の色（Project の色。無ければ Epic の Project の色）。
    fn line(&self) -> Option<Rgba> {
        self.project
            .as_ref()
            .and_then(|(_, c)| *c)
            .or_else(|| self.epics.iter().find_map(|(_, c)| *c))
    }
}

/// 一度に並べる Epic のラベルの数（残りは「+N」）。
const TOPIC_EPICS_MAX: usize = 4;

/// 話題のラベル 1 つ（控えめな小さい札）。色の点と枠に Project の色を使い、文字はテーマの文字の色にする
/// （Project の色の文字はテーマによって読みにくいため）。
fn topic_chip(label: String, color: Option<Rgba>) -> gpui::Div {
    let c = color.unwrap_or_else(theme::dim);
    let mut bg = c;
    bg.a = 0.10;
    let mut edge = c;
    edge.a = 0.45;
    div()
        .flex()
        .items_center()
        .gap(px(4.))
        // 長い Project の名前は … で切り、見出しの行の幅を超えない
        .min_w_0()
        .px(px(5.))
        .rounded_md()
        .border_1()
        .border_color(edge)
        .bg(bg)
        .text_size(px(10.5))
        .text_color(theme::dim())
        .child(div().flex_none().w(px(6.)).h(px(6.)).rounded_full().bg(c))
        .child(div().min_w_0().truncate().child(label))
}

/// Main session の claude の応答。見出しに話題のラベル（Project と Epic。Epic は押すと詳細を開く）を出し、
/// 左端に線を引く（Project の色。話題の無い応答はテーマの枠線の色）。
#[allow(clippy::too_many_arguments)]
fn reply_bubble(
    sel: &Selection,
    known: &dyn Fn(Ref) -> bool,
    images: Option<&ChatImages>,
    key: i64,
    text: &str,
    at: Option<i64>,
    label: Option<&TopicLabel>,
    cx: &mut Context<BoardApp>,
) -> AnyElement {
    let raw = text.to_string();
    let line = label
        .and_then(TopicLabel::line)
        .unwrap_or_else(theme::border);
    let mut chips: Vec<AnyElement> = vec![];
    if let Some(l) = label {
        if let Some((name, c)) = &l.project {
            chips.push(topic_chip(name.clone(), *c).into_any_element());
        }
        for (n, c) in l.epics.iter().take(TOPIC_EPICS_MAX) {
            let id = *n;
            chips.push(
                topic_chip(format!("#{id}"), *c)
                    .id(SharedString::from(format!("topic-{key}-{id}")))
                    .cursor_pointer()
                    .hover(|d| d.text_color(theme::text()))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select(Sel::Epic(id), cx);
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        if l.epics.len() > TOPIC_EPICS_MAX {
            chips.push(
                div()
                    .text_size(px(10.5))
                    .text_color(theme::muted())
                    .child(format!("+{}", l.epics.len() - TOPIC_EPICS_MAX))
                    .into_any_element(),
            );
        }
    }
    div()
        .flex()
        .child(
            div()
                .max_w(gpui::relative(0.92))
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .pl(px(8.))
                .pr_2()
                .py_1()
                .border_l_2()
                .border_color(line)
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_x_2()
                        .gap_y(px(2.))
                        .text_xs()
                        .child(div().text_color(theme::ok()).child("claude"))
                        .when_some(at.filter(|t| *t > 0), |d, t| {
                            d.child(div().text_color(theme::muted()).child(ago(t)))
                        })
                        .child(copy_link(format!("copy-msg-{key}"), "コピー", raw, cx))
                        .children(chips),
                )
                .child(
                    div()
                        .text_sm()
                        .child(markdown_view(sel, known, images, key, text, cx)),
                ),
        )
        .into_any_element()
}

/// 書いている途中の返答（中継から）。
fn writing_bubble(
    sel: &Selection,
    known: &dyn Fn(Ref) -> bool,
    key: i64,
    text: &str,
    cx: &mut Context<BoardApp>,
) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(2.))
        .px_2()
        .py_1()
        .rounded_md()
        .border_1()
        .border_color(theme::border())
        .child(
            div()
                .text_xs()
                .text_color(theme::ok())
                .child("claude（書いています…）"),
        )
        .child(
            div()
                .text_sm()
                // 書いている途中のパスは読み違えうるので、画像は書き終わってから出す
                .child(markdown_view(
                    sel,
                    known,
                    None,
                    key,
                    &format!("{text}▍"),
                    cx,
                )),
        )
        .into_any_element()
}

/// 小さな「コピー」の文字ボタン（押すと `text` をクリップボードへ）。
fn copy_link(id: String, label: &str, text: String, cx: &mut Context<BoardApp>) -> AnyElement {
    div()
        .id(SharedString::from(id))
        .flex_shrink_0()
        .text_xs()
        .text_color(theme::muted())
        .cursor_pointer()
        .hover(|d| d.text_color(theme::accent()))
        .child(label.to_string())
        // 押しても文字の選択を始めない
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
            this.flash("コピーしました");
            cx.notify();
        }))
        .into_any_element()
}

/// Markdown の本文を描く。文字のまとまりはすべて `sel` に登録し、選べるようにする。
/// 見出し・コードブロック以外の文では、実在する Epic・Task・レビューなどの番号をリンクにする（ui/refs.rs）。
///
/// `images` があれば、文の中の画像のファイル（読んでよい場所の中のもの）を、そのまとまりの下にその場で出す。
pub(super) fn markdown_view(
    sel: &Selection,
    known: &dyn Fn(Ref) -> bool,
    images: Option<&ChatImages>,
    key: i64,
    text: &str,
    cx: &mut Context<BoardApp>,
) -> AnyElement {
    let mut shown: Vec<PathBuf> = vec![];
    let mut sub: u32 = 0;
    let mut next = || {
        sub += 1;
        (key, sub)
    };
    let mut col = div().flex().flex_col().gap_1().min_w_0();
    for (i, mut b) in markdown::parse(text).into_iter().enumerate() {
        linkify_block(&mut b, known);
        // まとまりの中の画像のファイル（Markdown の画像・リンクの行き先・文の中のパス）
        let found: Vec<PathBuf> = match (&b, images) {
            (Block::Para(r) | Block::Quote(r) | Block::Item { body: r, .. }, Some(ctx)) => {
                ctx.find(std::slice::from_ref(r))
            }
            (Block::Table { header, rows, .. }, Some(ctx)) => {
                let all: Vec<Rich> = header
                    .iter()
                    .chain(rows.iter().flatten())
                    .cloned()
                    .collect();
                ctx.find(&all)
            }
            _ => vec![],
        };
        // 発言と発言の間は空行、同じ発言の中のまとまりは改行でつなぐ
        let sep = if i == 0 { "\n\n" } else { "\n" };
        let el = chat_block(sel, b, sep, i == 0, &mut next, cx);
        col = col.child(el);
        for p in found {
            if shown.contains(&p) {
                continue;
            }
            col = col.child(image_view::thumb(
                format!("chat-img-{key}-{}", shown.len()),
                &p,
                "",
                image_view::THUMB_MAX_H,
            ));
            shown.push(p);
        }
    }
    col.into_any_element()
}

/// 本文・表の文の中の、実在する Epic・Task・レビューなどの番号をリンクにする（入れ子のまとまりの中も）。
fn linkify_block(b: &mut Block, known: &dyn Fn(Ref) -> bool) {
    match b {
        Block::Para(r) | Block::Quote(r) | Block::Item { body: r, .. } => refs::linkify(r, known),
        Block::Table { header, rows, .. } => {
            for r in header.iter_mut().chain(rows.iter_mut().flatten()) {
                refs::linkify(r, known)
            }
        }
        Block::Alert { body, .. } | Block::Details { body, .. } => {
            for b in body {
                linkify_block(b, known)
            }
        }
        Block::Footnotes(notes) => {
            for (_, r) in notes {
                refs::linkify(r, known)
            }
        }
        Block::Heading(..) | Block::Code { .. } | Block::Rule => {}
    }
}

/// 会話の本文の 1 つのまとまりを描く（Alerts・`<details>` の中身は入れ子で描く）。
/// `first` は発言の初めのまとまりか（表の初めの枠の区切りを空行にする）。
fn chat_block(
    sel: &Selection,
    b: Block,
    sep: &'static str,
    first: bool,
    next: &mut dyn FnMut() -> (i64, u32),
    cx: &mut Context<BoardApp>,
) -> AnyElement {
    match b {
        Block::Heading(level, r) => div()
            .mt_1()
            .font_weight(FontWeight::BOLD)
            .text_size(match level {
                1 => px(17.),
                2 => px(15.),
                _ => px(14.),
            })
            .child(sel.text(next(), &r, sep, ""))
            .into_any_element(),
        Block::Para(r) => div()
            .child(sel.text(next(), &r, sep, ""))
            .into_any_element(),
        Block::Item {
            depth,
            marker,
            body,
        } => div()
            .flex()
            .gap_1()
            .pl(px(depth as f32 * 14.))
            .child(
                div()
                    .flex_shrink_0()
                    .text_color(theme::dim())
                    .child(marker.clone()),
            )
            .child(div().flex_1().min_w_0().child(sel.text(
                next(),
                &body,
                sep,
                &format!("{}{marker} ", "  ".repeat(depth)),
            )))
            .into_any_element(),
        Block::Code { lang, text } => {
            let k = next();
            div()
                .flex()
                .flex_col()
                .rounded_md()
                .bg(theme::card())
                .border_1()
                .border_color(theme::border())
                .child(
                    div()
                        .flex()
                        .px_2()
                        .pt(px(2.))
                        .text_xs()
                        .text_color(theme::muted())
                        .child(lang)
                        .child(div().flex_1())
                        .child(copy_link(
                            format!("copy-code-{}-{}", k.0, k.1),
                            "コピー",
                            text.clone(),
                            cx,
                        )),
                )
                .child(
                    div()
                        .px_2()
                        .pb_1()
                        .font_family(theme::mono())
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .child(sel.text(k, &Rich::plain(&text), sep, "")),
                )
                .into_any_element()
        }
        Block::Quote(r) => div()
            .pl_2()
            .border_l_2()
            .border_color(theme::border())
            .text_color(theme::dim())
            .child(sel.text(next(), &r, sep, ""))
            .into_any_element(),
        Block::Table {
            aligns,
            header,
            rows,
        } => {
            let mut t = div()
                .flex()
                .flex_col()
                .rounded_md()
                .border_1()
                .border_color(theme::border());
            for (ri, row) in std::iter::once(&header).chain(rows.iter()).enumerate() {
                let mut r = div()
                    .flex()
                    .when(ri > 0, |d| d.border_t_1().border_color(theme::border()))
                    .when(ri == 0, |d| {
                        d.bg(theme::card()).font_weight(FontWeight::BOLD)
                    });
                for (ci, cell) in row.iter().enumerate() {
                    let csep = match (first, ri, ci) {
                        (_, _, c) if c > 0 => "\t",
                        (true, 0, _) => "\n\n",
                        _ => "\n",
                    };
                    let align = aligns.get(ci).copied().unwrap_or(Align::Left);
                    r = r.child(
                        // flex にすると文字が折り返さないので、寄せは文字の寄せで行う
                        div()
                            .flex_1()
                            .min_w_0()
                            .px_1()
                            .py(px(2.))
                            .when(ci > 0, |d| d.border_l_1().border_color(theme::border()))
                            .text_align(match align {
                                Align::Left => gpui::TextAlign::Left,
                                Align::Center => gpui::TextAlign::Center,
                                Align::Right => gpui::TextAlign::Right,
                            })
                            .child(sel.text(next(), cell, csep, "")),
                    );
                }
                t = t.child(r);
            }
            t.into_any_element()
        }
        Block::Rule => div()
            .my_1()
            .h(px(1.))
            .bg(theme::border())
            .into_any_element(),
        Block::Alert { kind, body } => {
            let c = kind.color();
            let mut d = div()
                .flex()
                .flex_col()
                .gap_1()
                .pl_2()
                .border_l(px(3.))
                .border_color(c)
                .child(
                    div()
                        .flex()
                        .gap_1()
                        .text_color(c)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(div().flex_shrink_0().child(kind.icon()))
                        .child(div().min_w_0().child(kind.title())),
                );
            for b in body {
                d = d.child(chat_block(sel, b, "\n", false, next, cx));
            }
            d.into_any_element()
        }
        // 会話には開閉の状態を持たないので、summary を見出しにして中身を開いたまま出す
        Block::Details { summary, body, .. } => {
            let mut inner = div().flex().flex_col().gap_1().min_w_0().pl_3();
            let head = div()
                .flex()
                .gap_1()
                .font_weight(FontWeight::SEMIBOLD)
                .child(div().flex_shrink_0().text_color(theme::dim()).child("▼"))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(sel.text(next(), &summary, sep, "")),
                );
            for b in body {
                inner = inner.child(chat_block(sel, b, "\n", false, next, cx));
            }
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(head)
                .child(inner)
                .into_any_element()
        }
        Block::Footnotes(notes) => {
            let mut col = div()
                .mt_1()
                .pt_1()
                .flex()
                .flex_col()
                .border_t_1()
                .border_color(theme::border())
                .text_size(px(12.))
                .text_color(theme::dim());
            for (n, body) in notes {
                let label = format!("{n}.");
                col = col.child(
                    div()
                        .flex()
                        .gap_1()
                        .child(div().flex_shrink_0().child(label.clone()))
                        .child(div().flex_1().min_w_0().child(sel.text(
                            next(),
                            &body,
                            sep,
                            &format!("{label} "),
                        ))),
                );
            }
            col.into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reply_key_is_only_assistant_text() {
        let role_of = |id: i64| match id {
            7 => Some(ChatRole::Assistant),
            8 => Some(ChatRole::Human),
            9 => Some(ChatRole::Ccc),
            10 => Some(ChatRole::System(SystemKind::Reminder)),
            _ => None,
        };
        // 応答の本文（部分の番号が付いても同じ発言）
        assert!(is_reply_key(7 * PARTS, &role_of));
        assert!(is_reply_key(7 * PARTS + 3, &role_of));
        // 人間の文・Task Board の知らせ・システム・見つからない発言は応答ではない
        assert!(!is_reply_key(8 * PARTS, &role_of));
        assert!(!is_reply_key(8 * PARTS + 1, &role_of));
        assert!(!is_reply_key(9 * PARTS, &role_of));
        assert!(!is_reply_key(10 * PARTS, &role_of));
        assert!(!is_reply_key(11 * PARTS, &role_of));
        // 履歴に取り込まれる前の返答・書いている途中の返答
        assert!(is_reply_key(DONE_KEY, &role_of));
        assert!(is_reply_key(LIVE_KEY + 2, &role_of));
    }

    #[test]
    fn follow_stops_while_reading_above_and_resumes_at_bottom() {
        let mut f = ChatFollow::default();
        // 最下段にいる間は、新しい出力・高さの変化で最下段へ移る
        assert!(f.tick(false, true, true, false).scroll);
        assert!(f.tick(false, false, false, false).scroll);
        assert!(!f.tick(false, false, true, false).scroll);
        // 上へスクロールしたら、新しい出力が来ても動かさず「最新へ」を出す
        f.wheel(30.);
        assert_eq!(
            f.tick(false, true, false, false),
            FollowAct {
                scroll: false,
                notify: true
            }
        );
        assert!(f.unseen);
        assert!(!f.tick(false, true, false, false).scroll);
        // 少しだけ上へ動かして最下段の近くにいても、上へ向かっている間は追いかけない
        assert!(!f.tick(false, true, true, false).scroll);
        assert!(!f.follow);
        // 下へスクロールして最下段に戻ったら再開する
        f.wheel(-30.);
        let a = f.tick(false, false, true, false);
        assert!(a.notify && f.follow && !f.unseen);
        assert!(f.tick(false, true, true, false).scroll);
        // 文字を選んでいる最中は動かさない
        assert!(!f.tick(false, true, false, true).scroll);
        // 「最新へ」・見る相手を切り替えたときは追いかけを再開して最下段へ
        f.wheel(10.);
        f.resume();
        assert!(f.follow);
        f.wheel(10.);
        assert!(f.tick(true, true, false, false).scroll);
        assert!(f.follow);
    }

    /// 発言の鍵 `keys` を並べた ChatItems（中身はどれも同じ行）。
    fn items_of(keys: impl IntoIterator<Item = i64>) -> ChatItems {
        let ids: Vec<(i64, u64)> = keys.into_iter().map(|k| (k, 0)).collect();
        ChatItems {
            items: ids.iter().map(|_| Item::Done).collect(),
            focus: ids.iter().map(|_| None).collect(),
            ids,
            slots: HashMap::new(),
        }
    }

    /// 会話の欄の list と並び（Main の「すべて」のように、直近 `n` 件の窓を並べる）。
    struct Pane {
        model: ChatModel,
        list: gpui::ListState,
        follow: ChatFollow,
        last: i64,
        n: i64,
    }

    impl Pane {
        fn new(n: i64) -> Pane {
            let mut p = Pane {
                model: ChatModel::default(),
                list: gpui::ListState::new(0, gpui::ListAlignment::Top, px(400.)),
                follow: ChatFollow::default(),
                last: n,
                n,
            };
            p.render();
            p.list.scroll_to_end();
            p
        }

        fn render(&mut self) {
            let keys = (self.last - self.n + 1..=self.last).map(|m| m * PARTS);
            self.model.sync(launch::MAIN, items_of(keys), &self.list);
        }

        /// 新しい発言が届いた（chat_tick → 描き直し）。`at_bottom` は前に描いたときに最下段にいたか。
        fn arrive(&mut self, at_bottom: bool) {
            self.last += 1;
            if self.follow.tick(false, true, at_bottom, false).scroll {
                self.list.scroll_to_end();
            }
            self.render();
        }

        /// 見ている一番上の行の発言の番号と、行の中の位置。
        fn top(&self) -> (i64, Pixels) {
            let t = self.list.logical_scroll_top();
            let key = self.model.ids.get(t.item_ix).map_or(-1, |x| x.0 / PARTS);
            (key, t.offset_in_item)
        }
    }

    #[test]
    fn jump_then_new_message_keeps_position() {
        // 直近 300 件の窓。答え待ちのフォームの位置（発言 250 の行）へ移った（apply_form_jump と同じ操作）
        let mut p = Pane::new(300);
        p.follow.hold();
        p.list.scroll_to(gpui::ListOffset {
            item_ix: 249,
            offset_in_item: px(12.),
        });
        assert_eq!(p.top(), (250, px(12.)));
        // 新しい発言が何件届いても（窓の先頭の発言が抜けても）、同じ行の同じ位置を見たまま
        for _ in 0..3 {
            p.arrive(false);
            assert_eq!(p.top(), (250, px(12.)));
        }
        assert_eq!(p.list.logical_scroll_top().item_ix, 246);
        // 新しい発言があることは「最新へ」で知らせる
        assert!(p.follow.unseen && !p.follow.follow);
        // 窓が無い（先頭が抜けない）並びでも同じ
        let mut q = Pane::new(5);
        q.follow.hold();
        q.list.scroll_to(gpui::ListOffset {
            item_ix: 2,
            offset_in_item: px(0.),
        });
        q.last += 1;
        q.follow.tick(false, true, false, false);
        q.model.sync(
            launch::MAIN,
            items_of((1..=q.last).map(|m| m * PARTS)),
            &q.list,
        );
        assert_eq!(q.top(), (3, px(0.)));
    }

    #[test]
    fn new_message_at_bottom_scrolls_to_latest() {
        let mut p = Pane::new(300);
        for _ in 0..3 {
            p.arrive(true);
            // 最下段（行の数の位置）へ送られる
            assert_eq!(p.list.logical_scroll_top().item_ix, p.list.item_count());
            assert_eq!(p.list.item_count(), 300);
        }
        assert!(p.follow.follow && !p.follow.unseen);
    }

    #[test]
    fn sync_keeps_measured_rows_when_window_slides() {
        // 窓の先頭が抜けて後ろに足されるときは、抜けた行・足した行だけを入れ替える（全体を入れ替えない）
        let mut p = Pane::new(4);
        p.list.scroll_to(gpui::ListOffset {
            item_ix: 1,
            offset_in_item: px(0.),
        });
        p.last += 1;
        p.render();
        assert_eq!(p.top(), (2, px(0.)));
        assert_eq!(p.list.item_count(), 4);
        // 先頭に足された（古い発言を読み足した）ときも、見ている行を保つ
        p.model.sync(
            launch::MAIN,
            items_of((0..=p.last).map(|m| m * PARTS)),
            &p.list,
        );
        assert_eq!(p.top(), (2, px(0.)));
        assert_eq!(p.list.item_count(), 6);
    }

    #[test]
    fn signature_changes_with_new_text() {
        let mut p = Preview::default();
        let a = chat_signature(&[], &p);
        p.active.entry(1).or_default().text.push('x');
        assert_ne!(chat_signature(&[], &p), a);
        assert_eq!(tail_chars("あいう\nえお", 4), "う えお");
    }

    #[test]
    fn ccc_fold_title_lists_kinds_and_numbers() {
        let text = "[ccc] Task Board からの知らせ（3 件）\n\
            - ccc の Epic #12「相談の画面」の完了の報告（完了条件 3/3・Task 2/2 済み）→ epic_get(12, view=review) で確かめて\n\
            - 相談 msg #40（Epic #14「x」）: どちらにしますか → answer(40, …) で答えてください\n\
            - Epic #9「y」が失敗: ビルドが通らない";
        assert_eq!(
            ccc_fold_title(text),
            "Task Board からの通知（3 件）: 完了の報告 #12・相談 #14・失敗 #9"
        );
    }

    #[test]
    fn ccc_fold_title_tolerates_other_shapes() {
        // 件数が無ければ行の数。番号が Epic でなければ最初の #N。種類が分からなければ「知らせ」
        let text = "[ccc] Task Board からの知らせ\n- 人間からの質問 msg #7（対象 全体）: なぜ？\n- Change #3 の確認\n- 何かあった";
        assert_eq!(
            ccc_fold_title(text),
            "Task Board からの通知（3 件）: 質問 #7・Change #3・通知"
        );
        let text = "[ccc] Task Board からの知らせ（2 件）\n- 要判断（Epic #5「z」）: 選んで\n- 人間の判断（Epic #6「w」）: A にする";
        assert_eq!(
            ccc_fold_title(text),
            "Task Board からの通知（2 件）: 要判断 #5・人間の判断 #6"
        );
        let text = "[ccc] Task Board からの知らせ（1 件）\n- ccc の Epic #8「z」の成果のマージ: Change #3「z」を main にマージしました（0123456789）";
        assert_eq!(
            ccc_fold_title(text),
            "Task Board からの通知（1 件）: マージ #8"
        );
        // 一覧の行が無くても件数だけは出す
        assert_eq!(
            ccc_fold_title("[ccc] Task Board からの知らせ（1 件）"),
            "Task Board からの通知（1 件）"
        );
    }

    #[test]
    fn ccc_fold_title_single_notice_uses_first_line() {
        assert_eq!(
            ccc_fold_title("[ccc] Epic #46 が完了しました"),
            "Epic #46 が完了しました"
        );
        let rules = "[ccc] 人間が ccc2 の画面で決まりごとを変えました。変わったものだけを知らせます（ほかは前のまま。全部は rules の list で見られます）。これからはこの内容に従ってください。\n\n- c1: 日本語で書く";
        let t = ccc_fold_title(rules);
        assert_eq!(t.chars().count(), CCC_TITLE_MAX);
        assert!(t.starts_with("人間が ccc2 の画面で決まりごとを変えました。"));
        assert!(t.ends_with('…'));
        assert_eq!(ccc_fold_title("[ccc]"), "Task Board からの通知");
    }

    #[test]
    fn ccc_fold_title_clips_long_lists() {
        let mut text = "[ccc] Task Board からの知らせ（20 件）".to_string();
        for i in 0..20 {
            text.push_str(&format!("\n- Epic #{i}「相談」が失敗: x"));
        }
        let t = ccc_fold_title(&text);
        assert_eq!(t.chars().count(), CCC_TITLE_MAX);
        // 題名の中の語（「相談」）は種類にしない
        assert!(t.starts_with("Task Board からの通知（20 件）: 失敗 #0・失敗 #1"));
    }
}

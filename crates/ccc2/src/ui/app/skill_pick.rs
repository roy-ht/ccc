//! 入力欄の上の操作の行（案内・「skill」「訂正」「送信」のボタン）と、「skill」ボタンの一覧
//! （docs/ccc2-profile-skills-design.md 4.3。Epic #272）。
//!
//! ```text
//! web の話題として送信します（タグ [Project: web] を付与）      [skill] [訂正] [送信]
//! ┌ 入力欄（横幅いっぱい）─────────────────────────────────────┐
//! └──────────────────────────────────────────────┘
//! ```
//!
//! - 「skill」ボタンで、その欄から今呼び出せる skill の一覧を出す（profile の skill・束に入る plugin の skill・
//!   「呼んだときだけ」の plugin の skill）。押すと入力欄に呼び出しの形を入れる（`insert_choice`。送る前に人間が見られる）
//! - 送るときに残っている `/skill:名前` は、今までどおり「呼んだときだけ」の skill の読み先の文に置き換える
//!   （Main が epic_create・epic_instruct に書く道。ccc2-board の置き換えと同じ）

use super::*;
use crate::skills::Listing;
use ccc2_board::plugins::{
    Agent, Load, SkillEntry, Target, bundled_skills, expand_skill_refs, on_demand_skills,
    skill_invocation_text,
};

/// 「skill」ボタンを持つ入力欄。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SkillBox {
    /// Main session の入力欄
    Main,
    /// Epic Agent に直接話す欄
    Agent,
    /// Epic の詳細の「担当の Epic Agent に指示」の欄（送る文の頭に「[ccc] 人間からの指示: 」が付く）
    Instr,
}

impl SkillBox {
    /// この欄から渡る先に出す skill か（出す先 main / worker / both）。
    fn wants(self, to: Target) -> bool {
        match self {
            SkillBox::Main => matches!(to, Target::Main | Target::Both),
            SkillBox::Agent | SkillBox::Instr => matches!(to, Target::Worker | Target::Both),
        }
    }

    /// この欄から渡るエージェントの種類（束の選び）。
    fn agent(self) -> Agent {
        match self {
            SkillBox::Main => Agent::Main,
            SkillBox::Agent | SkillBox::Instr => Agent::Worker,
        }
    }

    /// 文の先頭の `/名前` が claude にそのまま届く欄か（「担当の Epic Agent に指示」は前に知らせの頭が付く）。
    fn slash_reaches(self) -> bool {
        !matches!(self, SkillBox::Instr)
    }
}

/// 一覧の 1 つ。
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Pick {
    /// profile/skills の skill（出し方。「出さない」は一覧に入れない）
    Profile {
        name: String,
        description: String,
        listing: Listing,
    },
    /// plugin の skill（読み込み方は `load`）
    Plugin(SkillEntry),
}

impl Pick {
    /// 呼ぶときの名前（profile は `名前`、plugin は `plugin:名前`）。
    pub(super) fn call_name(&self) -> String {
        match self {
            Pick::Profile { name, .. } => name.clone(),
            Pick::Plugin(e) => e.qualified(),
        }
    }

    fn description(&self) -> &str {
        match self {
            Pick::Profile { description, .. } => description,
            Pick::Plugin(e) => &e.description,
        }
    }

    /// 一覧に添える種類。
    pub(super) fn kind_label(&self) -> &'static str {
        match self {
            Pick::Profile {
                listing: Listing::UserOnly,
                ..
            } => "profile・人間の /名前 だけ",
            Pick::Profile { .. } => "profile",
            Pick::Plugin(e) => match e.load {
                Load::Always => "plugin・常に読み込む",
                Load::NameOnly => "plugin・名前だけ",
                Load::OnDemand => "plugin・呼んだときだけ",
            },
        }
    }

    /// モデル（Skill ツール）からは呼べず、人間が先頭に `/名前` と打つときだけ呼べるもの。
    fn user_only(&self) -> bool {
        matches!(
            self,
            Pick::Profile {
                listing: Listing::UserOnly,
                ..
            }
        )
    }
}

/// 欄 `which` に出す一覧（profile → 束の plugin → 呼んだときだけ の順）から、その欄では呼べないものを除く。
/// 「人間の /名前 だけ」の profile の skill は、先頭の `/名前` が claude に届かない欄には出さない。
pub(super) fn visible(which: SkillBox, all: Vec<Pick>) -> Vec<Pick> {
    all.into_iter()
        .filter(|p| which.slash_reaches() || !p.user_only())
        .collect()
}

/// 一覧から選んだときに入力欄へ入れる文（今の文 `text` を直したもの）。
/// - 「呼んだときだけ」の plugin: SKILL.md の読み先の文を末尾に足す
/// - そのほか、先頭の `/名前` が届く欄（Main・Epic Agent）: 先頭に `/名前 `（plugin は `/plugin:名前 `）。
///   先頭に別の `/名前` があれば入れ替える
/// - 「担当の Epic Agent に指示」の欄: 「skill `名前` を使う。」を末尾に足す（モデルが Skill ツールで呼ぶ）
pub(super) fn insert_choice(which: SkillBox, text: &str, p: &Pick) -> String {
    let append = |body: &str| {
        if text.trim().is_empty() {
            format!("{body}\n")
        } else {
            format!("{}\n{body}\n", text.trim_end())
        }
    };
    match p {
        Pick::Plugin(e) if e.load == Load::OnDemand => append(&skill_invocation_text(e)),
        _ if which.slash_reaches() => {
            let rest = match ccc2_board::topic::slash_head(text) {
                Some(n) => &text[n..],
                None => text.trim_start(),
            };
            format!("/{} {rest}", p.call_name())
        }
        _ => append(&format!("skill `{}` を使う。", p.call_name())),
    }
}

impl BoardApp {
    /// このアカウントの「呼んだときだけ」の skill（`which` の欄から渡る先のもの。送るときの `/skill:` の置き換えに使う）。
    fn on_demand_index(&self, which: SkillBox) -> Result<Vec<SkillEntry>, String> {
        let level = crate::levels::level_of(&self.account.id).unwrap_or(self.account.level);
        Ok(
            on_demand_skills(&crate::config::root(), &self.paths_dir, level)?
                .into_iter()
                .filter(|e| which.wants(e.to))
                .collect(),
        )
    }

    /// 欄 `which` から今呼び出せる skill の一覧。読めなかったものは理由を返す（「無い」と見せない）。
    fn skill_picks(&self, which: SkillBox) -> (Vec<Pick>, Vec<String>) {
        let mut out = vec![];
        let mut errors = vec![];
        let profile = crate::config::Paths {
            dir: self.paths_dir.clone(),
        }
        .profile();
        for (s, l) in crate::skills::invocable(&profile) {
            out.push(Pick::Profile {
                name: s.name,
                description: s.description,
                listing: l,
            });
        }
        let level = crate::levels::level_of(&self.account.id).unwrap_or(self.account.level);
        match bundled_skills(
            &crate::config::root(),
            &self.paths_dir,
            level,
            which.agent(),
        ) {
            Ok(v) => out.extend(v.into_iter().map(Pick::Plugin)),
            Err(e) => errors.push(format!("plugin の skill を読めませんでした: {e}")),
        }
        match self.on_demand_index(which) {
            Ok(v) => out.extend(v.into_iter().map(Pick::Plugin)),
            Err(e) => errors.push(format!("呼んだときだけの skill を読めませんでした: {e}")),
        }
        (visible(which, out), errors)
    }

    fn skill_input(&self, which: SkillBox) -> Entity<TextInput> {
        match which {
            SkillBox::Main => self.main_input.clone(),
            SkillBox::Agent => self.agent_input.clone(),
            SkillBox::Instr => self.instr_input.clone(),
        }
    }

    /// 送る前に、文の中の `/skill:名前` を置き換える。見つからない名前は知らせる。
    pub(super) fn expand_skills(&mut self, which: SkillBox, text: String) -> String {
        if !text.contains("/skill:") {
            return text;
        }
        let index = match self.on_demand_index(which) {
            Ok(v) => v,
            Err(e) => {
                self.flash(format!("/skill: を置き換えられませんでした: {e}"));
                return text;
            }
        };
        let (out, missing) = expand_skill_refs(&text, &index);
        if !missing.is_empty() {
            self.flash(format!(
                "skill {} は見つかりません（/skill: は呼んだときだけの skill だけを置き換えます。設定 → plugin の「読み込み方」で選びます）",
                missing.join("・")
            ));
        }
        out
    }

    /// 入力欄の上の操作の行: 左に案内（`hint`。無ければ空き）、右に「skill」（Main は「訂正」も）と「送信」。
    pub(super) fn input_bar(
        &self,
        which: SkillBox,
        hint: Option<String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let input = self.skill_input(which);
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(theme::dim())
                    .children(hint),
            )
            .child(self.skill_button(which, cx))
            .when(which == SkillBox::Main, |d| {
                d.child(self.correct_button(cx))
            })
            .child(div().flex_none().child(button(
                &format!("input-send-{which:?}"),
                "送信",
                theme::accent(),
                cx.listener(move |_, _, _, cx| {
                    input.update(cx, |i, cx| i.submit_now(cx));
                }),
            )))
            .into_any_element()
    }

    /// 「skill」ボタンと、押すと上に開く一覧。
    fn skill_button(&self, which: SkillBox, cx: &mut Context<Self>) -> AnyElement {
        let open = self.skill_open == Some(which);
        div()
            .relative()
            .flex_none()
            .child(button(
                &format!("skill-open-{which:?}"),
                "skill",
                if open { theme::accent() } else { theme::dim() },
                cx.listener(move |this, _, _, cx| {
                    this.skill_open = if this.skill_open == Some(which) {
                        None
                    } else {
                        Some(which)
                    };
                    cx.notify();
                }),
            ))
            .when(open, |d| {
                d.child(
                    gpui::deferred(self.skill_list(which, cx).on_mouse_down_out(cx.listener(
                        |this, _, _, cx| {
                            this.skill_open = None;
                            cx.notify();
                        },
                    )))
                    .with_priority(1),
                )
            })
            .into_any_element()
    }

    /// 「skill」ボタンの一覧（ボタンの上に開く）。
    fn skill_list(&self, which: SkillBox, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let (picks, errors) = self.skill_picks(which);
        let input = self.skill_input(which);
        let mut list = div()
            .id(SharedString::from(format!("skill-list-{which:?}")))
            .absolute()
            .bottom(px(26.))
            .right_0()
            .w(px(420.))
            .max_h(px(360.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .p_1()
            .gap(px(2.))
            .rounded_md()
            .border_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .shadow_lg()
            .occlude()
            .text_xs();
        for e in errors {
            list = list.child(div().px_2().text_color(theme::danger()).child(e));
        }
        if picks.is_empty() {
            list = list.child(
                div()
                    .px_2()
                    .py_1()
                    .text_color(theme::muted())
                    .child("今呼び出せる skill はありません（profile の skills/ か、設定 → plugin で足します）"),
            );
        }
        for (n, p) in picks.into_iter().enumerate() {
            let input = input.clone();
            let desc = p.description().to_string();
            list = list.child(
                div()
                    .id(SharedString::from(format!("skill-pick-{which:?}-{n}")))
                    .flex()
                    .flex_col()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|d| d.bg(theme::card_selected()))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(theme::mono())
                                    .text_color(theme::text())
                                    .child(p.call_name()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(theme::dim())
                                    .child(p.kind_label()),
                            ),
                    )
                    .when(!desc.is_empty(), |d| {
                        d.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(theme::muted())
                                .child(desc),
                        )
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let t = input.read(cx).text();
                        let next = insert_choice(which, &t, &p);
                        input.update(cx, |i, cx| i.set_text(&next, cx));
                        input.read(cx).focus_handle(cx).focus(window, cx);
                        this.skill_open = None;
                        cx.notify();
                    })),
            );
        }
        list
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn plugin(name: &str, load: Load) -> Pick {
        Pick::Plugin(SkillEntry {
            name: name.into(),
            plugin: "acme-docs".into(),
            plugin_id: "acme-docs@acme-market".into(),
            version: "1.0.0".into(),
            dir: PathBuf::from(format!("/x/acme-docs/skills/{name}")),
            description: "架空の説明".into(),
            to: Target::Both,
            load,
        })
    }

    fn profile(name: &str, listing: Listing) -> Pick {
        Pick::Profile {
            name: name.into(),
            description: String::new(),
            listing,
        }
    }

    #[test]
    fn slash_names_go_to_the_head_where_they_reach_claude() {
        let p = profile("notes", Listing::On);
        assert_eq!(insert_choice(SkillBox::Main, "", &p), "/notes ");
        assert_eq!(
            insert_choice(SkillBox::Main, "まとめて", &p),
            "/notes まとめて"
        );
        // 先頭の別の skill は入れ替える
        let d = plugin("deck", Load::Always);
        assert_eq!(
            insert_choice(SkillBox::Agent, "/notes まとめて", &d),
            "/acme-docs:deck まとめて"
        );
        assert_eq!(
            insert_choice(SkillBox::Main, "資料", &plugin("deck", Load::NameOnly)),
            "/acme-docs:deck 資料"
        );
    }

    #[test]
    fn instruction_box_asks_in_words_and_on_demand_points_to_the_file() {
        let d = plugin("deck", Load::Always);
        assert_eq!(
            insert_choice(SkillBox::Instr, "資料を作って", &d),
            "資料を作って\nskill `acme-docs:deck` を使う。\n"
        );
        let o = plugin("deck", Load::OnDemand);
        for w in [SkillBox::Main, SkillBox::Instr] {
            let t = insert_choice(w, "資料を作って", &o);
            assert!(t.starts_with("資料を作って\n[skill deck"), "{t}");
            assert!(t.contains("/x/acme-docs/skills/deck/SKILL.md"));
        }
    }

    #[test]
    fn user_only_profile_skills_are_hidden_where_slash_cannot_reach() {
        let all = || {
            vec![
                profile("a", Listing::On),
                profile("b", Listing::UserOnly),
                plugin("deck", Load::Always),
            ]
        };
        assert_eq!(visible(SkillBox::Main, all()).len(), 3);
        assert_eq!(visible(SkillBox::Agent, all()).len(), 3);
        let instr: Vec<String> = visible(SkillBox::Instr, all())
            .iter()
            .map(Pick::call_name)
            .collect();
        assert_eq!(instr, vec!["a", "acme-docs:deck"]);
        assert_eq!(all()[1].kind_label(), "profile・人間の /名前 だけ");
        assert_eq!(all()[2].kind_label(), "plugin・常に読み込む");
    }
}

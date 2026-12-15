pub mod app;
pub mod chooser;
mod components;
mod diagram;
pub mod diff_review;
pub mod explorer;
pub mod highlight;
mod html_tags;
pub mod image_view;
pub mod markdown;
pub mod memory;
pub mod notify_editor;
pub mod path_editor;
mod plugin_search;
mod plugin_tree;
pub mod plugins_editor;
pub mod refs;
pub mod selectable;
pub mod settings;
pub mod stream;
pub mod text_input;
pub mod token_sources_editor;
pub mod whiteboard;
pub mod workspace;

/// 配色。Light（白背景・既定）・Dark・Soft（白に近い暖色）と Catppuccin の 4 つ（Latte・Frappé・Macchiato・Mocha）を持ち、各部品はここの関数だけで色を決める
/// （部品の中に色を直接書かない）。選んだテーマは `~/.ccc2/ui-theme` に保存する。
pub mod theme {
    use gpui::{App, Hsla, Rgba, rgb, rgba};
    use std::sync::atomic::{AtomicU8, Ordering};

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Mode {
        Light,
        Dark,
        Soft,
        /// Catppuccin（https://github.com/catppuccin/catppuccin 。MIT。docs/ccc2-themes.md）
        Latte,
        Frappe,
        Macchiato,
        Mocha,
    }

    impl Mode {
        /// 選べる順（テーマのメニューの並び）。
        pub const ALL: [Mode; 7] = [
            Mode::Light,
            Mode::Dark,
            Mode::Soft,
            Mode::Latte,
            Mode::Frappe,
            Mode::Macchiato,
            Mode::Mocha,
        ];

        pub fn parse(s: &str) -> Option<Mode> {
            Mode::ALL.into_iter().find(|m| m.as_str() == s.trim())
        }
        /// 保存する名前（`~/.ccc2/ui-theme`）。
        pub fn as_str(self) -> &'static str {
            match self {
                Mode::Light => "light",
                Mode::Dark => "dark",
                Mode::Soft => "soft",
                Mode::Latte => "catppuccin-latte",
                Mode::Frappe => "catppuccin-frappe",
                Mode::Macchiato => "catppuccin-macchiato",
                Mode::Mocha => "catppuccin-mocha",
            }
        }
        /// 画面に出す名前。
        pub fn label(self) -> &'static str {
            match self {
                Mode::Light => "ライト",
                Mode::Dark => "ダーク",
                Mode::Soft => "ソフト",
                Mode::Latte => "Catppuccin Latte",
                Mode::Frappe => "Catppuccin Frappé",
                Mode::Macchiato => "Catppuccin Macchiato",
                Mode::Mocha => "Catppuccin Mocha",
            }
        }
        /// 次のテーマ（メニューの並びの順。最後の次は最初）。
        pub fn next(self) -> Mode {
            Mode::ALL[(self.index() as usize + 1) % Mode::ALL.len()]
        }
        fn index(self) -> u8 {
            Mode::ALL.iter().position(|m| *m == self).unwrap_or(0) as u8
        }
        fn from_index(i: u8) -> Mode {
            Mode::ALL.get(i as usize).copied().unwrap_or(Mode::Light)
        }
    }

    /// 1 つのテーマの色（0xRRGGBB。selection だけ 0xRRGGBBAA）。
    struct Palette {
        bg: u32,
        panel: u32,
        card: u32,
        card_hover: u32,
        card_selected: u32,
        input_bg: u32,
        border: u32,
        text: u32,
        dim: u32,
        muted: u32,
        accent: u32,
        selection: u32,
        ok: u32,
        warn: u32,
        warn_bg: u32,
        danger: u32,
        violet: u32,
        /// 裏の作業待ち（入力待ちの ok と見分ける色）
        teal: u32,
        /// コードの色分け（keyword・string・comment・number・type・key・meta の順。highlight.rs の Tok）
        syntax: [u32; 7],
        /// Diff の足した行・消した行の背景
        diff_add: u32,
        diff_del: u32,
    }

    /// 白背景。文字・状態の色は白に対して 4.5:1 以上の明暗の差を取る。
    const LIGHT: Palette = Palette {
        bg: 0xffffff,
        panel: 0xf5f6f8,
        card: 0xf0f2f5,
        card_hover: 0xe6e9ee,
        card_selected: 0xdbe7fb,
        input_bg: 0xffffff,
        border: 0xd3d7de,
        text: 0x1d2026,
        dim: 0x4d535d,
        muted: 0x676d77,
        accent: 0x1d68d0,
        selection: 0x1d68d038,
        ok: 0x12744f,
        warn: 0x935c00,
        warn_bg: 0xfdf3df,
        danger: 0xc2342c,
        violet: 0x6e44c2,
        teal: 0x0b7285,
        syntax: [
            0xc0282f, 0x0a3069, 0x5c636c, 0x0550ae, 0x8a3500, 0x116329, 0x7140c9,
        ],
        diff_add: 0xe3f6e8,
        diff_del: 0xfde8e7,
    };

    /// 暗い背景・控えめな強調（これまでの配色）。
    const DARK: Palette = Palette {
        bg: 0x16171a,
        panel: 0x1d1f23,
        card: 0x25282d,
        card_hover: 0x2d3137,
        card_selected: 0x2f3a4d,
        input_bg: 0x121316,
        border: 0x34383f,
        text: 0xe6e7ea,
        dim: 0xa4a8b0,
        muted: 0x80858e,
        accent: 0x5b9cf5,
        selection: 0x5b9cf540,
        ok: 0x3fb68b,
        warn: 0xe0a030,
        warn_bg: 0x2e2614,
        danger: 0xe0605a,
        violet: 0xa98be8,
        teal: 0x3bc9db,
        syntax: [
            0xff7b72, 0xa5d6ff, 0x939ba5, 0x79c0ff, 0xffa657, 0x7ee787, 0xd2a8ff,
        ],
        diff_add: 0x1d3527,
        diff_del: 0x3d2124,
    };

    /// ライトとほとんど同じ白さで、地・横の欄・カード・枠線・文字にほんのり暖色を足したもの
    /// （紙のような背景・黒すぎない墨色の文字。人間が候補 3 つから選んだもの）。
    const SOFT: Palette = Palette {
        bg: 0xfffdfb,
        panel: 0xf8f6f2,
        card: 0xf4f1ec,
        card_hover: 0xebe7e0,
        card_selected: 0xece5d8,
        input_bg: 0xfffffe,
        border: 0xddd9d0,
        text: 0x33302c,
        dim: 0x57524b,
        muted: 0x69635b,
        accent: 0x2b62a3,
        selection: 0x2b62a333,
        ok: 0x2f6d3a,
        warn: 0x8a5600,
        warn_bg: 0xfbf1dc,
        danger: 0xb03a2e,
        violet: 0x6e47a6,
        teal: 0x1f6d73,
        syntax: [
            0xb03a2e, 0x24507a, 0x69635b, 0x2b62a3, 0x8a4a14, 0x2f6d3a, 0x6e47a6,
        ],
        diff_add: 0xe7f2e2,
        diff_del: 0xfbe7e2,
    };

    /// Catppuccin Latte（docs/ccc2-themes.md）
    const LATTE: Palette = Palette {
        bg: 0xeff1f5,
        panel: 0xe6e9ef,
        card: 0xccd0da,
        card_hover: 0xc4c8d3,
        card_selected: 0xd2d4dc,
        input_bg: 0xdce0e8,
        border: 0xbcc0cc,
        text: 0x4c4f69,
        dim: 0x5c5f77,
        muted: 0x6c6f85,
        accent: 0x1e66f5,
        selection: 0x7c7f934c,
        ok: 0x40a02b,
        warn: 0xdf8e1d,
        warn_bg: 0xecdfce,
        danger: 0xd20f39,
        violet: 0x8839ef,
        teal: 0x179299,
        syntax: [
            0x8839ef, 0x40a02b, 0x7c7f93, 0xfe640b, 0xdf8e1d, 0x1e66f5, 0xea76cb,
        ],
        diff_add: 0xd0e2d1,
        diff_del: 0xeac8d3,
    };

    /// Catppuccin Frappé（docs/ccc2-themes.md）
    const FRAPPE: Palette = Palette {
        bg: 0x303446,
        panel: 0x292c3c,
        card: 0x414559,
        card_hover: 0x494e63,
        card_selected: 0x494e63,
        input_bg: 0x232634,
        border: 0x51576d,
        text: 0xc6d0f5,
        dim: 0xb5bfe2,
        muted: 0xa5adce,
        accent: 0x8caaee,
        selection: 0x949cbb4c,
        ok: 0xa6d189,
        warn: 0xe5c890,
        warn_bg: 0x514f53,
        danger: 0xe78284,
        violet: 0xca9ee6,
        teal: 0x81c8be,
        syntax: [
            0xca9ee6, 0xa6d189, 0x949cbb, 0xef9f76, 0xe5c890, 0x8caaee, 0xf4b8e4,
        ],
        diff_add: 0x455052,
        diff_del: 0x514251,
    };

    /// Catppuccin Macchiato（docs/ccc2-themes.md）
    const MACCHIATO: Palette = Palette {
        bg: 0x24273a,
        panel: 0x1e2030,
        card: 0x363a4f,
        card_hover: 0x40445a,
        card_selected: 0x404459,
        input_bg: 0x181926,
        border: 0x494d64,
        text: 0xcad3f5,
        dim: 0xb8c0e0,
        muted: 0xa5adcb,
        accent: 0x8aadf4,
        selection: 0x939ab74c,
        ok: 0xa6da95,
        warn: 0xeed49f,
        warn_bg: 0x48464c,
        danger: 0xed8796,
        violet: 0xc6a0f6,
        teal: 0x8bd5ca,
        syntax: [
            0xc6a0f6, 0xa6da95, 0x939ab7, 0xf5a97f, 0xeed49f, 0x8aadf4, 0xf5bde6,
        ],
        diff_add: 0x3b474a,
        diff_del: 0x48384b,
    };

    /// Catppuccin Mocha（docs/ccc2-themes.md）
    const MOCHA: Palette = Palette {
        bg: 0x1e1e2e,
        panel: 0x181825,
        card: 0x313244,
        card_hover: 0x3b3c4f,
        card_selected: 0x3b3d4f,
        input_bg: 0x11111b,
        border: 0x45475a,
        text: 0xcdd6f4,
        dim: 0xbac2de,
        muted: 0xa6adc8,
        accent: 0x89b4fa,
        selection: 0x9399b24c,
        ok: 0xa6e3a1,
        warn: 0xf9e2af,
        warn_bg: 0x454145,
        danger: 0xf38ba8,
        violet: 0xcba6f7,
        teal: 0x94e2d5,
        syntax: [
            0xcba6f7, 0xa6e3a1, 0x9399b2, 0xfab387, 0xf9e2af, 0x89b4fa, 0xf5c2e7,
        ],
        diff_add: 0x364143,
        diff_del: 0x443244,
    };

    static MODE: AtomicU8 = AtomicU8::new(0);

    pub fn mode() -> Mode {
        Mode::from_index(MODE.load(Ordering::Relaxed))
    }

    fn set_mode(m: Mode) {
        MODE.store(m.index(), Ordering::Relaxed);
    }

    fn file() -> std::path::PathBuf {
        crate::config::root().join("ui-theme")
    }

    /// 保存したテーマを読む（無い・読めないときは Light）。起動時に 1 回呼ぶ。
    pub fn load() {
        let m = std::fs::read_to_string(file())
            .ok()
            .and_then(|s| Mode::parse(&s))
            .unwrap_or(Mode::Light);
        set_mode(m);
    }

    /// テーマを選んで保存し、開いているすべてのウィンドウを描き直す。
    pub fn select(m: Mode, cx: &mut App) {
        set_mode(m);
        let f = file();
        if let Some(dir) = f.parent() {
            let _ = ccc2_perm::create_dir_all(dir);
        }
        let _ = ccc2_perm::write(f, m.as_str());
        cx.refresh_windows();
    }

    /// 次のテーマへ切り替える（Light → Dark → Soft）。
    pub fn cycle(cx: &mut App) {
        select(mode().next(), cx);
    }

    fn p() -> &'static Palette {
        match mode() {
            Mode::Light => &LIGHT,
            Mode::Dark => &DARK,
            Mode::Soft => &SOFT,
            Mode::Latte => &LATTE,
            Mode::Frappe => &FRAPPE,
            Mode::Macchiato => &MACCHIATO,
            Mode::Mocha => &MOCHA,
        }
    }

    pub fn bg() -> Rgba {
        rgb(p().bg)
    }
    pub fn panel() -> Rgba {
        rgb(p().panel)
    }
    pub fn card() -> Rgba {
        rgb(p().card)
    }
    pub fn card_hover() -> Rgba {
        rgb(p().card_hover)
    }
    pub fn card_selected() -> Rgba {
        rgb(p().card_selected)
    }
    pub fn input_bg() -> Rgba {
        rgb(p().input_bg)
    }
    pub fn border() -> Rgba {
        rgb(p().border)
    }
    pub fn text() -> Rgba {
        rgb(p().text)
    }
    pub fn dim() -> Rgba {
        rgb(p().dim)
    }
    pub fn muted() -> Hsla {
        Hsla::from(rgb(p().muted))
    }
    pub fn accent() -> Rgba {
        rgb(p().accent)
    }
    pub fn selection() -> Rgba {
        rgba(p().selection)
    }
    pub fn ok() -> Rgba {
        rgb(p().ok)
    }
    pub fn warn() -> Rgba {
        rgb(p().warn)
    }
    /// 警告の枠の中の背景。
    pub fn warn_bg() -> Rgba {
        rgb(p().warn_bg)
    }
    pub fn danger() -> Rgba {
        rgb(p().danger)
    }
    pub fn violet() -> Rgba {
        rgb(p().violet)
    }
    /// 裏の作業待ちの色。
    pub fn teal() -> Rgba {
        rgb(p().teal)
    }
    pub fn mono() -> &'static str {
        "Menlo"
    }
    /// コードの色分けの色。
    pub fn syntax(t: crate::ui::highlight::Tok) -> Rgba {
        use crate::ui::highlight::Tok;
        let i = match t {
            Tok::Keyword => 0,
            Tok::String => 1,
            Tok::Comment => 2,
            Tok::Number => 3,
            Tok::Type => 4,
            Tok::Key => 5,
            Tok::Meta => 6,
        };
        rgb(p().syntax[i])
    }
    /// Diff の足した行の背景。
    pub fn diff_add() -> Rgba {
        rgb(p().diff_add)
    }
    /// Diff の消した行の背景。
    pub fn diff_del() -> Rgba {
        rgb(p().diff_del)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// WCAG の相対輝度。
        fn lum(c: u32) -> f64 {
            let ch = |v: u32| {
                let v = v as f64 / 255.0;
                if v <= 0.03928 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * ch((c >> 16) & 0xff) + 0.7152 * ch((c >> 8) & 0xff) + 0.0722 * ch(c & 0xff)
        }

        fn contrast(a: u32, b: u32) -> f64 {
            let (x, y) = (lum(a), lum(b));
            (x.max(y) + 0.05) / (x.min(y) + 0.05)
        }

        #[test]
        fn text_is_readable_in_all_themes() {
            for (name, t) in [("light", &LIGHT), ("dark", &DARK), ("soft", &SOFT)] {
                for (bg_name, bg) in [
                    ("bg", t.bg),
                    ("panel", t.panel),
                    ("card", t.card),
                    ("card_hover", t.card_hover),
                    ("input_bg", t.input_bg),
                ] {
                    assert!(contrast(t.text, bg) >= 7.0, "{name} text/{bg_name}");
                    assert!(contrast(t.dim, bg) >= 4.5, "{name} dim/{bg_name}");
                }
                // 補足の文字（muted）と状態の色は、地の背景で 4.5:1 以上
                for (fg_name, fg) in [
                    ("muted", t.muted),
                    ("accent", t.accent),
                    ("ok", t.ok),
                    ("warn", t.warn),
                    ("danger", t.danger),
                    ("violet", t.violet),
                    ("teal", t.teal),
                ] {
                    assert!(contrast(fg, t.bg) >= 4.5, "{name} {fg_name}/bg");
                    assert!(contrast(fg, t.panel) >= 4.0, "{name} {fg_name}/panel");
                }
                assert!(contrast(t.text, t.warn_bg) >= 7.0, "{name} text/warn_bg");
                // コードの色分けは、地・コードの枠・Diff の行の背景で 4.5:1 以上
                for (i, c) in t.syntax.iter().enumerate() {
                    for (bg_name, bg) in [
                        ("bg", t.bg),
                        ("card", t.card),
                        ("diff_add", t.diff_add),
                        ("diff_del", t.diff_del),
                    ] {
                        let r = contrast(*c, bg);
                        assert!(r >= 4.5, "{name} syntax[{i}]/{bg_name} = {r:.2}");
                    }
                }
                assert!(contrast(t.text, t.diff_add) >= 7.0, "{name} text/diff_add");
                assert!(contrast(t.text, t.diff_del) >= 7.0, "{name} text/diff_del");
                assert!(contrast(t.warn, t.warn_bg) >= 4.5, "{name} warn/warn_bg");
            }
        }

        /// Catppuccin は公式の色の値をそのまま使うので、ccc2 の基準（本文 7:1・状態の色 4.5:1）に届かない所がある
        /// （docs/ccc2-themes.md の表）。ここでは、本文と補足の文字が読める最低限（地で 7:1・4.5:1、どの面でも 4.5:1・3:1）を確かめる
        #[test]
        fn catppuccin_text_is_readable() {
            for (name, t) in [
                ("latte", &LATTE),
                ("frappe", &FRAPPE),
                ("macchiato", &MACCHIATO),
                ("mocha", &MOCHA),
            ] {
                assert!(contrast(t.text, t.bg) >= 7.0, "{name} text/bg");
                assert!(contrast(t.dim, t.bg) >= 4.5, "{name} dim/bg");
                for (bg_name, bg) in [
                    ("panel", t.panel),
                    ("card", t.card),
                    ("card_hover", t.card_hover),
                    ("card_selected", t.card_selected),
                    ("input_bg", t.input_bg),
                    ("warn_bg", t.warn_bg),
                    ("diff_add", t.diff_add),
                    ("diff_del", t.diff_del),
                ] {
                    let r = contrast(t.text, bg);
                    assert!(r >= 4.5, "{name} text/{bg_name} = {r:.2}");
                    let r = contrast(t.dim, bg);
                    assert!(r >= 3.0, "{name} dim/{bg_name} = {r:.2}");
                }
            }
        }

        #[test]
        fn mode_round_trips() {
            for m in Mode::ALL {
                assert_eq!(Mode::parse(m.as_str()), Some(m));
                assert_eq!(Mode::from_index(m.index()), m);
                let mut n = m;
                for _ in 0..Mode::ALL.len() {
                    n = n.next();
                }
                assert_eq!(n, m);
            }
            assert_eq!(Mode::parse("other"), None);
            assert_eq!(Mode::Mocha.next(), Mode::Light);
            assert_eq!(Mode::parse(" catppuccin-mocha\n"), Some(Mode::Mocha));
        }
    }
}

use ccc2_board::{EpicState, MessageKind, TaskState};
use gpui::Rgba;

pub fn state_color(s: EpicState) -> Rgba {
    match s {
        EpicState::Pending => theme::dim(),
        EpicState::Running => theme::accent(),
        EpicState::NeedsDecision => theme::warn(),
        EpicState::Reported => theme::violet(),
        EpicState::Done => theme::ok(),
        EpicState::Failed => theme::danger(),
        EpicState::Cancelled => theme::dim(),
    }
}

/// Task の状態の色。
pub fn task_color(s: TaskState) -> Rgba {
    match s {
        TaskState::Todo => theme::dim(),
        TaskState::Doing => theme::accent(),
        TaskState::Waiting => theme::warn(),
        TaskState::Done => theme::ok(),
        TaskState::Dropped => theme::dim(),
    }
}

pub fn kind_color(k: MessageKind) -> Rgba {
    match k {
        MessageKind::Report => theme::ok(),
        MessageKind::Failure => theme::danger(),
        MessageKind::Ask | MessageKind::Decision | MessageKind::Review => theme::warn(),
        MessageKind::Question | MessageKind::Answer => theme::violet(),
        MessageKind::Instruction | MessageKind::Judgment => theme::accent(),
        MessageKind::Progress | MessageKind::System => theme::dim(),
    }
}

/// 「3 分前」の形。
pub fn ago(ms: i64) -> String {
    ago_at(ccc2_board::now_ms(), ms)
}

/// `now`（ミリ秒）から見た `ms` の経過時間の表示（`ago` の中身。テストのため時刻を受け取る）。
pub(crate) fn ago_at(now: i64, ms: i64) -> String {
    let d = (now - ms).max(0) / 1000;
    match d {
        0..=59 => format!("{d} 秒前"),
        60..=3599 => format!("{} 分前", d / 60),
        3600..=86399 => format!("{} 時間前", d / 3600),
        _ => format!("{} 日前", d / 86400),
    }
}

/// `now`（ミリ秒）から見た、これからの時刻 `ms` までの長さの表示（「あと 12 分」。過ぎていれば「3 分過ぎ」）。
pub(crate) fn until_at(now: i64, ms: i64) -> String {
    let span = |d: i64| match d {
        0..=59 => format!("{d} 秒"),
        60..=3599 => format!("{} 分", d / 60),
        3600..=86399 => format!("{} 時間", d / 3600),
        _ => format!("{} 日", d / 86400),
    };
    if ms >= now {
        format!("あと {}", span((ms - now) / 1000))
    } else {
        format!("{}過ぎ", span((now - ms) / 1000))
    }
}

pub fn short_path(p: &str) -> String {
    let home = crate::config::home().display().to_string();
    if let Some(rest) = p.strip_prefix(&home) {
        format!("~{rest}")
    } else {
        p.to_string()
    }
}

/// 画面の文字列から末尾の空行を除き、最後の `n` 行を返す。
pub fn tail_lines(s: &str, n: usize) -> String {
    let lines: Vec<&str> = s.lines().collect();
    let end = lines
        .iter()
        .rposition(|l| !l.trim().is_empty())
        .map(|i| i + 1)
        .unwrap_or(0);
    let start = end.saturating_sub(n);
    lines[start..end].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn until_counts_down_and_past() {
        assert_eq!(until_at(0, 12 * 60_000 + 5), "あと 12 分");
        assert_eq!(until_at(3 * 60_000, 0), "3 分過ぎ");
        assert_eq!(until_at(0, 2 * 3_600_000), "あと 2 時間");
    }

    #[test]
    fn ago_picks_the_unit() {
        let now = 1_000_000_000;
        assert_eq!(ago_at(now, now), "0 秒前");
        assert_eq!(ago_at(now, now + 5_000), "0 秒前", "先の時刻は 0 秒前");
        assert_eq!(ago_at(now, now - 59_999), "59 秒前");
        assert_eq!(ago_at(now, now - 60_000), "1 分前");
        assert_eq!(ago_at(now, now - 3_599_000), "59 分前");
        assert_eq!(ago_at(now, now - 3_600_000), "1 時間前");
        assert_eq!(ago_at(now, now - 86_399_000), "23 時間前");
        assert_eq!(ago_at(now, now - 86_400_000 * 3), "3 日前");
    }

    #[test]
    fn tail_lines_drops_trailing_blank() {
        assert_eq!(tail_lines("a\nb\nc\n\n  \n", 2), "b\nc");
        assert_eq!(tail_lines("", 5), "");
    }
}

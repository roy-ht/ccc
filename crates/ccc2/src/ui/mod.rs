pub mod app;
pub mod chooser;
mod components;
pub mod diff_review;
pub mod explorer;
pub mod highlight;
pub mod markdown;
pub mod memory;
pub mod notify_editor;
pub mod path_editor;
pub mod refs;
pub mod selectable;
pub mod settings;
pub mod stream;
pub mod text_input;
pub mod workspace;

/// 配色。Light（白背景・既定）と Dark の 2 つを持ち、各部品はここの関数だけで色を決める
/// （部品の中に色を直接書かない）。選んだテーマは `~/.ccc2/ui-theme` に保存する。
pub mod theme {
    use gpui::{App, Hsla, Rgba, rgb, rgba};
    use std::sync::atomic::{AtomicBool, Ordering};

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Mode {
        Light,
        Dark,
    }

    impl Mode {
        pub fn parse(s: &str) -> Option<Mode> {
            match s.trim() {
                "light" => Some(Mode::Light),
                "dark" => Some(Mode::Dark),
                _ => None,
            }
        }
        pub fn as_str(self) -> &'static str {
            match self {
                Mode::Light => "light",
                Mode::Dark => "dark",
            }
        }
        pub fn toggled(self) -> Mode {
            match self {
                Mode::Light => Mode::Dark,
                Mode::Dark => Mode::Light,
            }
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

    static DARK_ON: AtomicBool = AtomicBool::new(false);

    pub fn mode() -> Mode {
        if DARK_ON.load(Ordering::Relaxed) {
            Mode::Dark
        } else {
            Mode::Light
        }
    }

    fn set_mode(m: Mode) {
        DARK_ON.store(m == Mode::Dark, Ordering::Relaxed);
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

    /// テーマを切り替えて保存し、開いているすべてのウィンドウを描き直す。
    pub fn toggle(cx: &mut App) {
        let m = mode().toggled();
        set_mode(m);
        let f = file();
        if let Some(dir) = f.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(f, m.as_str());
        cx.refresh_windows();
    }

    fn p() -> &'static Palette {
        match mode() {
            Mode::Light => &LIGHT,
            Mode::Dark => &DARK,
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
        fn text_is_readable_in_both_themes() {
            for (name, t) in [("light", &LIGHT), ("dark", &DARK)] {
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

        #[test]
        fn mode_round_trips() {
            for m in [Mode::Light, Mode::Dark] {
                assert_eq!(Mode::parse(m.as_str()), Some(m));
                assert_eq!(m.toggled().toggled(), m);
            }
            assert_eq!(Mode::parse("other"), None);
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

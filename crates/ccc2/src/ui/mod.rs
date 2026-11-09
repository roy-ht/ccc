pub mod app;
pub mod chooser;
mod components;
pub mod explorer;
pub mod settings;
pub mod stream;
pub mod text_input;
pub mod workspace;

/// 配色（暗い背景・控えめな強調）。
pub mod theme {
    use gpui::{Hsla, Rgba, rgb, rgba};

    pub fn bg() -> Rgba {
        rgb(0x16171a)
    }
    pub fn panel() -> Rgba {
        rgb(0x1d1f23)
    }
    pub fn card() -> Rgba {
        rgb(0x25282d)
    }
    pub fn card_hover() -> Rgba {
        rgb(0x2d3137)
    }
    pub fn card_selected() -> Rgba {
        rgb(0x2f3a4d)
    }
    pub fn input_bg() -> Rgba {
        rgb(0x121316)
    }
    pub fn border() -> Rgba {
        rgb(0x34383f)
    }
    pub fn text() -> Rgba {
        rgb(0xe6e7ea)
    }
    pub fn dim() -> Rgba {
        rgb(0xa4a8b0)
    }
    pub fn muted() -> Hsla {
        Hsla::from(rgb(0x6c717a))
    }
    pub fn accent() -> Rgba {
        rgb(0x5b9cf5)
    }
    pub fn selection() -> Rgba {
        rgba(0x5b9cf540)
    }
    pub fn ok() -> Rgba {
        rgb(0x3fb68b)
    }
    pub fn warn() -> Rgba {
        rgb(0xe0a030)
    }
    pub fn danger() -> Rgba {
        rgb(0xe0605a)
    }
    pub fn violet() -> Rgba {
        rgb(0xa98be8)
    }
    pub fn mono() -> &'static str {
        "Menlo"
    }
}

use ccc2_board::{EpicState, MessageKind};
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
    let d = (ccc2_board::now_ms() - ms).max(0) / 1000;
    match d {
        0..=59 => format!("{d} 秒前"),
        60..=3599 => format!("{} 分前", d / 60),
        3600..=86399 => format!("{} 時間前", d / 3600),
        _ => format!("{} 日前", d / 86400),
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
    fn tail_lines_drops_trailing_blank() {
        assert_eq!(tail_lines("a\nb\nc\n\n  \n", 2), "b\nc");
        assert_eq!(tail_lines("", 5), "");
    }
}

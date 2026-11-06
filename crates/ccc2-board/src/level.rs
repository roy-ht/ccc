//! アカウントの情報のレベル（低い順に B → A → S）と、レベルの間で情報を流してよいかの判定。
//!
//! - 内容を読めるのは、相手のレベルが自分以下のとき（同じレベル同士は読める）
//! - 内容を書けるのは、相手のレベルが自分以上のとき（同じレベル同士は書ける）

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Level {
    B,
    A,
    S,
}

impl Level {
    pub fn label(self) -> &'static str {
        match self {
            Level::B => "B",
            Level::A => "A",
            Level::S => "S",
        }
    }

    /// "B" / "A" / "S"（大文字・小文字は問わない）。それ以外は None。
    /// 知らない値を勝手に B などに読み替えない（読める範囲の判断を誤らないため。扱いは呼ぶ側が決める）。
    pub fn parse(s: &str) -> Option<Level> {
        match s.trim().to_ascii_uppercase().as_str() {
            "B" => Some(Level::B),
            "A" => Some(Level::A),
            "S" => Some(Level::S),
            _ => None,
        }
    }

    /// `self` のレベルから `other` の内容を読めるか。
    pub fn can_read(self, other: Level) -> bool {
        other <= self
    }

    /// `self` のレベルから `other` へ内容を書けるか（引き継ぎを頼めるか）。
    pub fn can_write(self, other: Level) -> bool {
        other >= self
    }
}

#[cfg(test)]
mod tests {
    use super::Level::*;
    use super::*;

    #[test]
    fn order_and_flow() {
        assert!(B < A && A < S);
        assert!(S.can_read(B) && A.can_read(A) && !B.can_read(A));
        assert!(B.can_write(S) && A.can_write(A) && !S.can_write(A));
        assert_eq!(Level::parse(" a "), Some(A));
        assert_eq!(Level::parse("x"), None);
        // 設定ファイルでの書き方
        assert_eq!(serde_json::to_string(&S).unwrap(), "\"S\"");
    }
}

//! 鍵（ディスクイメージのパスワード）と、その取り出し先の口（KeySource。docs/ccc2-secure-workspace.md 4.1）。
//!
//! - 鍵はメモリにだけ、使う数秒だけ置く。捨てるときに 0 で上書きする。`Debug` には中身を出さない
//! - 取り出し先は Keeper（ccc2 の端末で持つ keeper shell。keeper.rs）。AWS KMS は差し替えの口だけ（段 5）

/// 鍵の値。複製しない・表示しない・捨てるときに 0 で上書きする。
pub struct Secret(Vec<u8>);

impl Secret {
    pub fn new(v: Vec<u8>) -> Secret {
        Secret(v)
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    /// 値を使う（hdiutil の標準入力へ流すときだけ）。
    pub fn expose(&self) -> &[u8] {
        &self.0
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Secret(長さ {})", self.0.len())
    }
}

/// バイト列を 0 で上書きする（最適化で消されないよう volatile で書く）。
pub fn wipe(v: &mut [u8]) {
    for b in v.iter_mut() {
        // SAFETY: 有効な &mut u8 への書き込み
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

/// 文字列を 0 で上書きしてから捨てる（取り出し先の応答の画面など、鍵を含みうるもの）。
pub fn wipe_string(s: String) {
    let mut b = s.into_bytes();
    wipe(&mut b);
}

/// 鍵を取り出せなかった理由（中身は出さない）。
#[derive(Debug, Clone, PartialEq)]
pub enum KeyError {
    /// 人間のログインのセッションが無い（Keeper にログインしてもらう）
    NeedLogin,
    /// まだ答えが揃っていない（ログインの途中・応答を待っている）。次の回にもう一度
    NotYet,
    /// 取り出せない（理由。鍵・応答の中身は入れない）
    Failed(String),
}

impl std::fmt::Display for KeyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KeyError::NeedLogin => f.write_str("Keeper にログインしてください"),
            KeyError::NotYet => f.write_str("Keeper の応答を待っています"),
            KeyError::Failed(s) => f.write_str(s),
        }
    }
}

/// 鍵の取り出し先（差し替えられる口）。
pub trait KeySource {
    /// 新しい鍵を作って預け、預けた先の印（Keeper のレコードの UID など。秘密ではない）と鍵を返す。
    fn create(&mut self, title: &str) -> Result<(String, Secret), KeyError>;
    /// 預けた鍵を取り出す。
    fn fetch(&mut self, record: &str) -> Result<Secret, KeyError>;
}

/// AWS KMS（段 5 で作る。いまは口だけ）。
pub struct KmsSource;

impl KeySource for KmsSource {
    fn create(&mut self, _title: &str) -> Result<(String, Secret), KeyError> {
        Err(KeyError::Failed(
            "AWS KMS の鍵の取り出しはまだ作っていません（段 5）".into(),
        ))
    }
    fn fetch(&mut self, _record: &str) -> Result<Secret, KeyError> {
        Err(KeyError::Failed(
            "AWS KMS の鍵の取り出しはまだ作っていません（段 5）".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_does_not_show_the_value() {
        let s = Secret::new(b"abcdef".to_vec());
        assert_eq!(format!("{s:?}"), "Secret(長さ 6)");
        assert_eq!(s.expose(), b"abcdef");
    }

    #[test]
    fn wipe_zeroes() {
        let mut v = b"abc".to_vec();
        wipe(&mut v);
        assert_eq!(v, vec![0, 0, 0]);
    }
}

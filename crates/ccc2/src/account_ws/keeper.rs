//! Keeper Commander の `keeper shell` を ccc2 の端末で持ち、鍵を取り出す（docs/ccc2-secure-workspace.md 4.3 の (a)）。
//!
//! - 端末（実行基盤の端末「keeper」）は ccc2 だけが持つ。人間はそこで SSO のログインをする
//! - ccc2 はその端末に `get <UID> --format password` を打ち込み、画面から応答を切り出す。読んだら `clear` で画面を消す
//! - 鍵のレコードを作るときは `password=$GEN:rand,64` で Commander に値を作らせる（ccc2 が作った値を打ち込まない）
//! - 画面の文字（鍵を含みうる）は、ログ・エラー文・ファイルに写さない。使い終わったら 0 で上書きする
//!
//! 画面の読み方（Commander 18.1 の作り。cli.py の get_prompt）:
//! - ログインしていなければ、入力の行は `Not logged in> `。ログインしていれば `My Vault> `（今のフォルダ）か `Keeper> `
//! - 打ち込んだ行は「プロンプト＋コマンド」で残り、応答の後に同じプロンプトがまた出る。その間が応答

use super::key::{KeyError, KeySource, Secret, wipe_string};
use std::time::{Duration, Instant};

/// 実行基盤の端末の名前。
pub const TERMINAL: &str = "keeper";
/// ログインしていないときのプロンプト。
const NOT_LOGGED_IN: &str = "Not logged in>";
/// 鍵の長さの下限（`$GEN:rand,64` で作る。短いものは応答の取り違えとみなす）。
const MIN_KEY_LEN: usize = 32;

/// 端末の口（実物は実行基盤。試験では偽物）。
pub trait Term {
    /// 1 行を打ち込んで Enter。
    fn type_line(&mut self, line: &str) -> Result<(), String>;
    /// 今見えている画面の文字。
    fn screen(&mut self) -> Result<String, String>;
    /// 待つ（試験では進めるだけ）。
    fn pause(&mut self, d: Duration) {
        std::thread::sleep(d);
    }
}

/// 入力の行の状態。
#[derive(Debug, Clone, PartialEq)]
pub enum Prompt {
    /// ログインしていて、コマンドを待っている（プロンプトの文字）
    Ready(String),
    /// ログインしていない
    NotLoggedIn,
    /// それ以外（ログインの途中の問い・起動の途中・コマンドの実行中）
    Other,
}

/// 画面の最後の行から、入力の行の状態を読む。
pub fn prompt_of(screen: &str) -> Prompt {
    let Some(last) = screen.lines().map(str::trim_end).rfind(|l| !l.is_empty()) else {
        return Prompt::Other;
    };
    if last == NOT_LOGGED_IN {
        Prompt::NotLoggedIn
    } else if last.ends_with('>') && last.chars().count() <= 120 && !last.starts_with("...") {
        Prompt::Ready(last.to_string())
    } else {
        Prompt::Other
    }
}

/// 打ち込んだ `command` の応答の行（打ち込んだ行の次から、同じプロンプトがまた出るまで）。まだ終わっていなければ None。
pub fn reply_after(screen: &str, command: &str) -> Option<Vec<String>> {
    let lines: Vec<&str> = screen.lines().map(str::trim_end).collect();
    let (i, prompt) = lines.iter().enumerate().rev().find_map(|(i, l)| {
        let head = l.strip_suffix(command)?.trim_end();
        head.ends_with('>').then(|| (i, head.to_string()))
    })?;
    let j = (i + 1..lines.len()).find(|&j| lines[j] == prompt)?;
    Some(
        lines[i + 1..j]
            .iter()
            .filter(|l| !l.is_empty())
            .map(|l| l.to_string())
            .collect(),
    )
}

/// レコードの UID として受け付ける形（Keeper の UID は base64url の 22 文字）。
pub fn valid_uid(s: &str) -> bool {
    (16..=32).contains(&s.len())
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// レコードの名前として受け付ける形（打ち込むので、空白や引用符を入れない）。
pub fn valid_title(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// keeper shell の端末から鍵を取り出す。
pub struct KeeperSource<T: Term> {
    pub term: T,
    /// 1 つのコマンドの応答を待つ上限
    pub timeout: Duration,
}

impl<T: Term> KeeperSource<T> {
    pub fn new(term: T) -> Self {
        KeeperSource {
            term,
            timeout: Duration::from_secs(30),
        }
    }

    /// 今のプロンプト（画面の文字はすぐ捨てる）。
    pub fn prompt(&mut self) -> Result<Prompt, KeyError> {
        let s = self.term.screen().map_err(KeyError::Failed)?;
        let p = prompt_of(&s);
        wipe_string(s);
        Ok(p)
    }

    fn ready(&mut self) -> Result<(), KeyError> {
        match self.prompt()? {
            Prompt::Ready(_) => Ok(()),
            Prompt::NotLoggedIn => Err(KeyError::NeedLogin),
            Prompt::Other => Err(KeyError::NotYet),
        }
    }

    /// 画面を消し、プロンプトが出るのを待つ。
    fn clear(&mut self) -> Result<(), KeyError> {
        self.term.type_line("clear").map_err(KeyError::Failed)?;
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            self.term.pause(Duration::from_millis(200));
            if let Prompt::Ready(_) = self.prompt()? {
                return Ok(());
            }
            if Instant::now() >= until {
                return Err(KeyError::Failed(
                    "keeper shell の画面を消した後のプロンプトが出ません".into(),
                ));
            }
        }
    }

    /// コマンドを打ち込み、応答の行を返す（鍵を含みうるので、使った側が捨てる）。
    fn command(&mut self, command: &str) -> Result<Vec<String>, KeyError> {
        self.ready()?;
        self.clear()?;
        self.term.type_line(command).map_err(KeyError::Failed)?;
        let until = Instant::now() + self.timeout;
        loop {
            self.term.pause(Duration::from_millis(300));
            let s = self.term.screen().map_err(KeyError::Failed)?;
            let r = reply_after(&s, command);
            let p = prompt_of(&s);
            wipe_string(s);
            if let Some(r) = r {
                return Ok(r);
            }
            if Instant::now() >= until {
                return Err(match p {
                    Prompt::Ready(_) => {
                        KeyError::Failed("keeper shell の応答を読めません（時間切れ）".into())
                    }
                    // セッションが切れてログインの問いに移った・ログアウトした
                    _ => KeyError::NeedLogin,
                });
            }
        }
    }
}

/// 応答の行から鍵を取り出す（1 行・空白なし・長さが下限以上のものだけ。それ以外は取り違えとみなす）。
fn take_key(mut lines: Vec<String>) -> Result<Secret, KeyError> {
    let r = if lines.len() == 1
        && lines[0].len() >= MIN_KEY_LEN
        && !lines[0].chars().any(char::is_whitespace)
    {
        Ok(Secret::new(lines.remove(0).into_bytes()))
    } else {
        // 中身は出さない（行の数と長さだけ）
        Err(KeyError::Failed(format!(
            "Keeper の応答が鍵の形ではありません（{} 行）。レコードの UID と password の欄を確かめてください",
            lines.len()
        )))
    };
    for l in lines {
        wipe_string(l);
    }
    r
}

impl<T: Term> KeySource for KeeperSource<T> {
    fn create(&mut self, title: &str) -> Result<(String, Secret), KeyError> {
        if !valid_title(title) {
            return Err(KeyError::Failed(format!(
                "レコードの名前に使えない文字があります: {title}"
            )));
        }
        let lines = self.command(&format!(
            "record-add -t {title} -rt login password=$GEN:rand,64"
        ))?;
        let uid = lines.iter().rev().find(|l| valid_uid(l.trim())).cloned();
        let n = lines.len();
        for l in lines {
            wipe_string(l);
        }
        let Some(uid) = uid else {
            return Err(KeyError::Failed(format!(
                "Keeper のレコードを作れませんでした（応答 {n} 行。keeper shell の画面を確かめてください）"
            )));
        };
        let uid = uid.trim().to_string();
        let key = self.fetch(&uid)?;
        Ok((uid, key))
    }

    fn fetch(&mut self, record: &str) -> Result<Secret, KeyError> {
        if !valid_uid(record) {
            return Err(KeyError::Failed(format!(
                "レコードの UID の形ではありません: {record}"
            )));
        }
        // ログインしていなければ何も打ち込まない
        self.ready()?;
        let lines = self.command(&format!("get {record} --format password"));
        // 鍵が出た画面を消す（読めなかったときも）
        let cleared = self.clear();
        let key = take_key(lines?)?;
        cleared?;
        Ok(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 打ち込まれた行に、決めた応答を返す偽の keeper shell。
    struct Fake {
        prompt: String,
        screen: Vec<String>,
        typed: Vec<String>,
        reply: fn(&str) -> Vec<String>,
    }

    impl Fake {
        fn new(prompt: &str, reply: fn(&str) -> Vec<String>) -> Fake {
            Fake {
                prompt: prompt.into(),
                screen: vec!["Keeper Commander".into(), format!("{prompt} ")],
                typed: vec![],
                reply,
            }
        }
    }

    impl Term for Fake {
        fn type_line(&mut self, line: &str) -> Result<(), String> {
            self.typed.push(line.to_string());
            self.screen.pop();
            if line == "clear" {
                self.screen.clear();
            } else {
                self.screen.push(format!("{} {line}", self.prompt));
                self.screen.extend((self.reply)(line));
            }
            self.screen.push(format!("{} ", self.prompt));
            Ok(())
        }
        fn screen(&mut self) -> Result<String, String> {
            Ok(self.screen.join("\n"))
        }
        fn pause(&mut self, _d: Duration) {}
    }

    const UID: &str = "AbCdEfGhIjKlMnOpQrStUv";
    const KEY: &str = "Zx9!@#$%()+;<>=?[]{}^.,abcdefghijklmnopqrstuvwxyz0123456789ABCD>";

    #[test]
    fn prompt_states() {
        assert_eq!(prompt_of("a\nNot logged in> \n\n"), Prompt::NotLoggedIn);
        assert_eq!(
            prompt_of("x\nMy Vault> "),
            Prompt::Ready("My Vault>".into())
        );
        assert_eq!(prompt_of("Selection: "), Prompt::Other);
        assert_eq!(prompt_of(""), Prompt::Other);
    }

    #[test]
    fn reply_is_between_the_command_and_the_next_prompt() {
        let s = "My Vault> get X --format password\nsecret>\nMy Vault>";
        assert_eq!(
            reply_after(s, "get X --format password"),
            Some(vec!["secret>".into()])
        );
        // まだ次のプロンプトが出ていない
        assert_eq!(
            reply_after(
                "My Vault> get X --format password\nsec",
                "get X --format password"
            ),
            None
        );
    }

    #[test]
    fn fetch_reads_the_key_and_clears_the_screen() {
        let mut k = KeeperSource::new(Fake::new("My Vault>", |l| {
            if l == format!("get {UID} --format password") {
                vec![KEY.into()]
            } else {
                vec!["?".into()]
            }
        }));
        let key = k.fetch(UID).unwrap();
        assert_eq!(key.expose(), KEY.as_bytes());
        assert_eq!(k.term.typed.last().map(String::as_str), Some("clear"));
        assert!(!k.term.screen.join("\n").contains(KEY));
    }

    #[test]
    fn fetch_without_login_asks_for_login() {
        let mut k = KeeperSource::new(Fake::new("Not logged in>", |_| vec![]));
        assert_eq!(k.fetch(UID).unwrap_err(), KeyError::NeedLogin);
        assert!(k.term.typed.is_empty());
    }

    #[test]
    fn fetch_rejects_error_text_and_does_not_echo_it() {
        let mut k = KeeperSource::new(Fake::new("My Vault>", |_| {
            vec!["get: Enter name or uid of existing record".into()]
        }));
        let e = k.fetch(UID).unwrap_err();
        assert!(
            matches!(&e, KeyError::Failed(m) if !m.contains("Enter name")),
            "{e:?}"
        );
    }

    #[test]
    fn create_lets_commander_generate_the_value() {
        let mut k = KeeperSource::new(Fake::new("My Vault>", |l| {
            if l.starts_with("record-add") {
                vec![UID.into()]
            } else if l.starts_with("get ") {
                vec![KEY.into()]
            } else {
                vec![]
            }
        }));
        let (uid, key) = k.create("ccc2-workspace-a").unwrap();
        assert_eq!(uid, UID);
        assert_eq!(key.len(), KEY.len());
        let add = k
            .term
            .typed
            .iter()
            .find(|l| l.starts_with("record-add"))
            .unwrap();
        assert!(add.contains("password=$GEN:rand,64"));
        assert!(!k.term.typed.iter().any(|l| l.contains(KEY)));
        assert!(k.create("bad title").is_err());
    }
}

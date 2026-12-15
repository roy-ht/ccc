//! 開いている窓との行き来（道具 = ccc2-mcp と、窓 = ccc2 のアプリは別のプロセス）。
//!
//! アカウントのディレクトリの `whiteboard/` にファイルを置いて受け渡す（docs/ccc2-whiteboard.md 5 章）。
//! - `open/<鍵>.json`: 窓が開いている印（ボードの場所・選んでいる要素・最後に確かめた時刻）。窓が 1 秒ごとに書き直す
//! - `req/<鍵>/<id>.json`: 道具からの頼み（読む・当てる・書き出す）
//! - `res/<鍵>/<id>.json`: 窓の答え
//!
//! 鍵はボードの絶対パスの指紋。印が 5 秒より古ければ、窓は閉じた（アプリが落ちた）ものとして扱う。

use super::scene::{Fnv, random_u64, write_atomic};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// 窓が開いている印を古いとみなすまでの時間。
pub const STALE_MS: i64 = 5_000;

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// ボードの鍵（絶対パスの指紋）。
pub fn key(board: &Path) -> String {
    let p = std::fs::canonicalize(board).unwrap_or_else(|_| board.to_path_buf());
    let mut h = Fnv::new();
    h.write(p.to_string_lossy().as_bytes());
    format!("{:016x}", h.finish())
}

/// 窓が開いている印。
#[derive(Debug, Clone, PartialEq)]
pub struct Presence {
    pub path: String,
    /// 人間が今選んでいる要素
    pub selected: Vec<String>,
    /// 文字の編集中・描いている途中の要素（board_apply で触れない）
    pub busy: Vec<String>,
    pub heartbeat: i64,
}

pub struct Spool {
    pub dir: PathBuf,
}

impl Spool {
    pub fn new(account_dir: &Path) -> Spool {
        Spool {
            dir: account_dir.join("whiteboard"),
        }
    }

    fn open_file(&self, key: &str) -> PathBuf {
        self.dir.join("open").join(format!("{key}.json"))
    }

    // ---- 窓（ccc2）の側 ----

    /// 開いている印を書く（選んでいる要素と、編集中・描いている途中の要素も）。
    pub fn announce(
        &self,
        board: &Path,
        selected: &[String],
        busy: &[String],
    ) -> Result<(), String> {
        let k = key(board);
        let f = self.open_file(&k);
        std::fs::create_dir_all(f.parent().expect("親")).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(self.dir.join("req").join(&k)).map_err(|e| e.to_string())?;
        let v = json!({
            "path": board.to_string_lossy(),
            "selected": selected,
            "busy": busy,
            "heartbeat": now_ms(),
            "pid": std::process::id(),
        });
        write_atomic(&f, v.to_string().as_bytes())
    }

    /// 閉じた（印と、答えていない頼みを消す）。
    pub fn withdraw(&self, board: &Path) {
        let k = key(board);
        let _ = std::fs::remove_file(self.open_file(&k));
        let _ = std::fs::remove_dir_all(self.dir.join("req").join(&k));
    }

    /// 来ている頼み（古い順）。読んだものは消す。
    pub fn take_requests(&self, board: &Path) -> Vec<Value> {
        let d = self.dir.join("req").join(key(board));
        let mut files: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(&d)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.extension().is_some_and(|x| x == "json")
                    && !p
                        .file_name()
                        .is_some_and(|n| n.to_string_lossy().starts_with('.'))
            })
            .map(|p| {
                let t = std::fs::metadata(&p)
                    .and_then(|m| m.modified())
                    .unwrap_or(std::time::UNIX_EPOCH);
                (t, p)
            })
            .collect();
        files.sort();
        files
            .into_iter()
            .filter_map(|(_, p)| {
                let v = std::fs::read_to_string(&p)
                    .ok()
                    .and_then(|t| serde_json::from_str(&t).ok());
                let _ = std::fs::remove_file(&p);
                v
            })
            .collect()
    }

    /// 頼みに答える。
    pub fn respond(&self, board: &Path, id: &str, answer: &Value) -> Result<(), String> {
        let d = self.dir.join("res").join(key(board));
        std::fs::create_dir_all(&d).map_err(|e| e.to_string())?;
        write_atomic(
            &d.join(format!("{}.json", safe(id))),
            answer.to_string().as_bytes(),
        )
    }

    // ---- 道具（ccc2-mcp）の側 ----

    /// 窓が開いていれば、その印。
    pub fn presence(&self, board: &Path) -> Option<Presence> {
        let t = std::fs::read_to_string(self.open_file(&key(board))).ok()?;
        let v: Value = serde_json::from_str(&t).ok()?;
        let heartbeat = v["heartbeat"].as_i64()?;
        if now_ms() - heartbeat > STALE_MS {
            return None;
        }
        Some(Presence {
            path: v["path"].as_str().unwrap_or("").to_string(),
            selected: strings(&v["selected"]),
            busy: strings(&v["busy"]),
            heartbeat,
        })
    }

    /// 窓に頼み、答えを待つ（`timeout` を過ぎたら頼みを取り下げて Err）。
    pub fn request(
        &self,
        board: &Path,
        mut req: Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        let k = key(board);
        let id = format!("{:016x}", random_u64());
        req["id"] = json!(id);
        let d = self.dir.join("req").join(&k);
        std::fs::create_dir_all(&d).map_err(|e| e.to_string())?;
        let f = d.join(format!("{id}.json"));
        write_atomic(&f, req.to_string().as_bytes())?;
        let res = self.dir.join("res").join(&k).join(format!("{id}.json"));
        let start = std::time::Instant::now();
        while start.elapsed() < timeout {
            if let Ok(t) = std::fs::read_to_string(&res) {
                let _ = std::fs::remove_file(&res);
                return serde_json::from_str(&t).map_err(|e| format!("窓の答えを読めません: {e}"));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = std::fs::remove_file(&f);
        Err(format!(
            "ホワイトボードの窓が {} 秒のうちに答えませんでした（窓を閉じてからもう一度試してください。閉じていればファイルに直接書きます）",
            timeout.as_secs()
        ))
    }
}

/// 文字列の配列（違う形なら空）。
pub fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| x.as_str().map(String::from))
        .collect()
}

fn safe(id: &str) -> String {
    id.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect()
}

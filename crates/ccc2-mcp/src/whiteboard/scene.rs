//! .excalidraw のファイル（Excalidraw の JSON）を読み書きする。
//!
//! - 知らない項目は触らずに残す（Excalidraw の版が上がって項目が増えても壊さない）ため、`serde_json::Value` のまま持つ
//! - 消した要素は Excalidraw と同じく `isDeleted: true` にして残す（取り消し・同時の編集で戻せるように）

use serde_json::{Value, json};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

/// 指示の付箋の色（Excalidraw の色の一覧の薄い赤。人間が色の一覧から選べる）。
pub const INSTRUCTION_COLOR: &str = "#ffc9c9";
/// 指示のフレームの名前の頭。
pub const INSTRUCTION_FRAME: &str = "指示";
/// Agent が作る付箋の色（薄い黄。指示の色と分ける）。
pub const STICKY_COLOR: &str = "#ffec99";

#[derive(Debug, Clone)]
pub struct Scene {
    pub doc: Value,
}

impl Scene {
    /// 中身の無いボード。
    pub fn empty() -> Scene {
        Scene {
            doc: json!({
                "type": "excalidraw",
                "version": 2,
                "source": "ccc2",
                "elements": [],
                "appState": {"gridSize": 20, "viewBackgroundColor": "#ffffff"},
                "files": {},
            }),
        }
    }

    /// 文から読む（空なら中身の無いボード）。
    pub fn parse(text: &str) -> Result<Scene, String> {
        if text.trim().is_empty() {
            return Ok(Scene::empty());
        }
        let doc: Value = serde_json::from_str(text)
            .map_err(|e| format!(".excalidraw の JSON として読めません: {e}"))?;
        if !doc.is_object() || !doc["elements"].is_array() {
            return Err(".excalidraw の形ではありません（elements がありません）".into());
        }
        Ok(Scene { doc })
    }

    pub fn load(path: &Path) -> Result<Scene, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("{} を読めません: {e}", path.display()))?;
        Scene::parse(&text)
    }

    pub fn to_text(&self) -> String {
        let mut s = serde_json::to_string_pretty(&self.doc).unwrap_or_default();
        s.push('\n');
        s
    }

    /// 同じディレクトリに書いてから置き換える（書きかけのファイルを残さない）。
    pub fn save(&self, path: &Path) -> Result<(), String> {
        write_atomic(path, self.to_text().as_bytes())
    }

    pub fn elements(&self) -> &[Value] {
        self.doc["elements"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn elements_mut(&mut self) -> &mut Vec<Value> {
        if !self.doc["elements"].is_array() {
            self.doc["elements"] = json!([]);
        }
        self.doc["elements"].as_array_mut().expect("配列")
    }

    /// 消していない要素。
    pub fn live(&self) -> impl Iterator<Item = &Value> {
        self.elements().iter().filter(|e| !is_deleted(e))
    }

    pub fn get(&self, id: &str) -> Option<&Value> {
        self.live().find(|e| s(e, "id") == id)
    }

    pub fn position(&self, id: &str) -> Option<usize> {
        self.elements()
            .iter()
            .position(|e| s(e, "id") == id && !is_deleted(e))
    }

    /// 版の印（要素の id と版から作る。board_read が返し、人間・Agent が同じものを見ているかの目安にする）。
    pub fn revision(&self) -> String {
        let mut h = Fnv::new();
        for e in self.elements() {
            h.write(s(e, "id").as_bytes());
            h.write(&i(e, "version").to_le_bytes());
            h.write(&[u8::from(is_deleted(e))]);
        }
        format!("{:08x}", h.finish() as u32)
    }

    /// 囲み（四角など）に入れた文字の要素。
    pub fn bound_text(&self, el: &Value) -> Option<&Value> {
        let id = el["boundElements"]
            .as_array()?
            .iter()
            .find(|b| b["type"] == "text")?["id"]
            .as_str()?
            .to_string();
        self.get(&id)
    }

    /// 要素の文（文字はそのもの・囲みは中の文字・フレームは名前・矢印は付けた文字）。
    pub fn text_of(&self, el: &Value) -> String {
        match s(el, "type") {
            "text" => s(el, "text").to_string(),
            "frame" | "magicframe" => s(el, "name").to_string(),
            _ => self
                .bound_text(el)
                .map(|t| s(t, "text").to_string())
                .unwrap_or_default(),
        }
    }
}

pub fn s<'a>(el: &'a Value, k: &str) -> &'a str {
    el[k].as_str().unwrap_or("")
}

pub fn f(el: &Value, k: &str) -> f64 {
    el[k].as_f64().unwrap_or(0.0)
}

pub fn i(el: &Value, k: &str) -> i64 {
    el[k].as_i64().unwrap_or(0)
}

pub fn is_deleted(el: &Value) -> bool {
    el["isDeleted"].as_bool().unwrap_or(false)
}

/// 外枠（x, y, 幅, 高さ）。線・矢印は点から求める。幅・高さが負のときも左上を返す。
pub fn bbox(el: &Value) -> (f64, f64, f64, f64) {
    let (x, y) = (f(el, "x"), f(el, "y"));
    if let Some(pts) = el["points"].as_array().filter(|p| !p.is_empty()) {
        let xs = pts.iter().map(|p| p[0].as_f64().unwrap_or(0.0));
        let ys = pts.iter().map(|p| p[1].as_f64().unwrap_or(0.0));
        let (x0, x1) = xs.fold((f64::MAX, f64::MIN), |(a, b), v| (a.min(v), b.max(v)));
        let (y0, y1) = ys.fold((f64::MAX, f64::MIN), |(a, b), v| (a.min(v), b.max(v)));
        return (x + x0, y + y0, x1 - x0, y1 - y0);
    }
    let (w, h) = (f(el, "width"), f(el, "height"));
    (x.min(x + w), y.min(y + h), w.abs(), h.abs())
}

/// 2 つの外枠が重なるか。
pub fn overlaps(a: (f64, f64, f64, f64), b: (f64, f64, f64, f64)) -> bool {
    a.0 < b.0 + b.2 && b.0 < a.0 + a.2 && a.1 < b.1 + b.3 && b.1 < a.1 + a.3
}

/// 文字の大きさの見積もり（幅, 高さ）。窓で開くと Excalidraw が測り直す。
pub fn measure_text(text: &str, font_size: f64) -> (f64, f64) {
    let lines: Vec<&str> = text.split('\n').collect();
    let w = lines
        .iter()
        .map(|l| {
            l.chars()
                .map(|c| if c.is_ascii() { 0.6 } else { 1.0 })
                .sum::<f64>()
        })
        .fold(0.0, f64::max)
        * font_size;
    let h = lines.len() as f64 * font_size * 1.25;
    (w.ceil().max(1.0), h.ceil())
}

/// 新しい要素の id（Excalidraw と同じ 21 文字の英数字）。
pub fn new_id() -> String {
    const ABC: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz_-";
    let mut n = random_u64();
    let mut out = String::with_capacity(21);
    for k in 0..21 {
        if k == 10 {
            n = random_u64();
        }
        out.push(ABC[(n & 63) as usize] as char);
        n >>= 6;
    }
    out
}

/// 乱数（要素の id・seed・versionNonce に使う。暗号には使わない）。
pub fn random_u64() -> u64 {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut h = Fnv::new();
    h.write(&t.to_le_bytes());
    h.write(&COUNTER.fetch_add(1, Ordering::Relaxed).to_le_bytes());
    h.write(&std::process::id().to_le_bytes());
    // FNV は下位の桁の散らばりが弱いので混ぜる（splitmix64 の仕上げ）
    let mut z = h.finish();
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
    z ^ (z >> 31)
}

pub fn random_i32() -> i64 {
    (random_u64() & 0x7fff_ffff) as i64
}

/// FNV-1a（64 bit）。ccc2 と ccc2-mcp で同じ値になる指紋に使う。
pub struct Fnv(u64);

impl Fnv {
    pub fn new() -> Fnv {
        Fnv(0xcbf29ce484222325)
    }
    pub fn write(&mut self, b: &[u8]) {
        for x in b {
            self.0 ^= u64::from(*x);
            self.0 = self.0.wrapping_mul(0x100000001b3);
        }
    }
    pub fn finish(&self) -> u64 {
        self.0
    }
}

impl Default for Fnv {
    fn default() -> Self {
        Fnv::new()
    }
}

/// 同じディレクトリに一時のファイル（. で始まる名前）を書いてから置き換える。
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let tmp = dir.join(format!(".{name}.{:x}.tmp", random_u64()));
    std::fs::write(&tmp, bytes).map_err(|e| format!("{} に書けません: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("{} に書けません: {e}", path.display())
    })
}

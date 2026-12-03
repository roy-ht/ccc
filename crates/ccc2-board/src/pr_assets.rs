//! PR の下書き（PR の作成・スレッドへの返信・会話欄のコメント）に添付する画像（docs/ccc2-github-pr.md「画像の添付」）。
//!
//! - 下書きを置くときに、エージェントが指した画像を Task Board の隣（`<board.db のディレクトリ>/pr-assets/`）へ
//!   sha256 の名前で写す。承認の窓はこの写しを見せ、送るときもこの写しを使う（承認したものと送るものを同じにする）
//! - 送るのは人間が承認した後の ccc2 本体だけ。上げた先（ref・コミット・URL）は下書きの `assets` に記録する
//! - 本文の `attachment:<名前>`・`attachment:<番号>` は上げた画像の URL に置き換え、本文に出てこない画像は末尾に足す

use super::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// 添付できる画像の拡張子。
pub const ASSET_EXTS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp"];
/// 1 枚の大きさの上限（バイト）。
pub const ASSET_MAX_BYTES: u64 = 10 * 1024 * 1024;
/// 1 件の下書きに添付できる枚数の上限。
pub const ASSET_MAX_COUNT: usize = 10;
/// 写しを置くディレクトリの名前（board.db と同じディレクトリの下）。
pub const ASSET_DIR: &str = "pr-assets";

/// 下書きに添付した画像 1 枚（写しの場所は `Board::asset_path`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    /// 元のファイルの名前（本文の `attachment:<名前>` と、上げた先のファイルの名前に使う）
    pub name: String,
    /// 中身の sha256（16 進）
    pub sha256: String,
    pub size: u64,
    /// 小文字の拡張子（png など）
    pub ext: String,
    /// エージェントが指した元のパス（記録だけ。送るときは使わない）
    #[serde(default)]
    pub source: String,
}

impl Attachment {
    /// 承認の窓などに出す 1 行（名前・大きさ）。
    pub fn label(&self) -> String {
        format!("{}（{}）", self.name, size_text(self.size))
    }
}

/// 上げた結果（下書きの `assets`）。送り直しのときは上げ直さずに使う。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Uploaded {
    /// 上げ方の名前（`hidden_ref` など）
    pub method: String,
    /// 作った ref（例: `refs/ccc/assets/<コミット>`）。片付けで消すもの
    pub ref_name: String,
    pub commit: String,
    /// 添付の順に、本文に埋める URL
    pub urls: Vec<String>,
}

/// 大きさを読みやすく（1.2 MB・340 KB・12 B）。
pub fn size_text(n: u64) -> String {
    if n >= 1024 * 1024 {
        format!("{:.1} MB", n as f64 / (1024.0 * 1024.0))
    } else if n >= 1024 {
        format!("{} KB", n.div_ceil(1024))
    } else {
        format!("{n} B")
    }
}

/// 中身の頭が拡張子どおりの画像か（拡張子だけ画像の別のファイルを上げないため）。
pub fn looks_like(ext: &str, b: &[u8]) -> bool {
    match ext {
        "png" => b.starts_with(b"\x89PNG\r\n\x1a\n"),
        "jpg" | "jpeg" => b.starts_with(&[0xFF, 0xD8, 0xFF]),
        "gif" => b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a"),
        "webp" => b.len() >= 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP",
        _ => false,
    }
}

pub fn sha256_hex(b: &[u8]) -> String {
    let d = Sha256::digest(b);
    d.iter().map(|x| format!("{x:02x}")).collect()
}

/// 上げた先のファイルの名前（`<番号>-<元の名前>`。名前は英数字・`-`・`_`・`.` 以外を `_` にする）。
pub fn upload_name(i: usize, a: &Attachment) -> String {
    let stem: String = Path::new(&a.name)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(60)
        .collect();
    let stem = if stem.trim_matches('_').is_empty() {
        "image".to_string()
    } else {
        stem
    };
    format!("{}-{stem}.{}", i + 1, a.ext)
}

/// 本文に画像の URL を埋める。`attachment:<名前>`・`attachment:<番号>`（1 から）を URL に置き換え、
/// 本文に出てこない画像は末尾に `![名前](URL)` で足す。
pub fn embed(body: &str, atts: &[Attachment], urls: &[String]) -> String {
    let mut out = body.to_string();
    let mut used = vec![false; atts.len()];
    // 長い名前から置き換える（`a.png` が `aa.png` の一部を食わないように）
    let mut keys: Vec<(String, usize)> = vec![];
    for (i, a) in atts.iter().enumerate() {
        keys.push((format!("attachment:{}", a.name), i));
        keys.push((format!("attachment:{}", i + 1), i));
    }
    keys.sort_by_key(|(k, _)| std::cmp::Reverse(k.len()));
    for (k, i) in keys {
        let Some(url) = urls.get(i) else { continue };
        if out.contains(&k) {
            // `attachment:1` が `attachment:10` の頭を食わないよう、次の文字が数字・名前の続きなら置き換えない
            let mut s = String::new();
            let mut rest = out.as_str();
            while let Some(p) = rest.find(&k) {
                let after = &rest[p + k.len()..];
                let cont = after
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_');
                s.push_str(&rest[..p]);
                if cont {
                    s.push_str(&k);
                } else {
                    s.push_str(url);
                    used[i] = true;
                }
                rest = after;
            }
            s.push_str(rest);
            out = s;
        }
    }
    let rest: Vec<String> = atts
        .iter()
        .enumerate()
        .filter(|(i, _)| !used[*i])
        .filter_map(|(i, a)| {
            urls.get(i)
                .map(|u| format!("![{}]({u})", alt_text(&a.name)))
        })
        .collect();
    if !rest.is_empty() {
        let trimmed = out.trim_end();
        out = if trimmed.is_empty() {
            rest.join("\n\n")
        } else {
            format!("{trimmed}\n\n{}", rest.join("\n\n"))
        };
    }
    out
}

/// Markdown の画像の alt に置ける文字だけにする。
fn alt_text(s: &str) -> String {
    s.chars()
        .map(|c| {
            if matches!(c, '[' | ']' | '\n') {
                ' '
            } else {
                c
            }
        })
        .collect()
}

impl Board {
    /// 画像の写しを置くディレクトリ（board.db のディレクトリの下）。メモリの DB では作れない。
    pub fn assets_dir(&self) -> Result<PathBuf> {
        let p = self.conn.path().filter(|p| !p.is_empty()).ok_or_else(|| {
            Error::Invalid("画像の写しを置く場所がありません（メモリの DB）".into())
        })?;
        Ok(Path::new(p)
            .parent()
            .map(|d| d.join(ASSET_DIR))
            .unwrap_or_else(|| PathBuf::from(ASSET_DIR)))
    }

    /// 添付の写しの場所。
    pub fn asset_path(&self, a: &Attachment) -> Result<PathBuf> {
        Ok(self.assets_dir()?.join(format!("{}.{}", a.sha256, a.ext)))
    }

    /// 画像を確かめて写す（拡張子・大きさ・中身の頭）。同じ中身の写しがあれば写さない。
    /// 読んでよい場所かは呼ぶ側（MCP の道具）が先に確かめる。
    pub fn store_asset(&self, src: &Path) -> Result<Attachment> {
        let name = src
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let ext = src
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        if !ASSET_EXTS.contains(&ext.as_str()) {
            return Err(Error::Invalid(format!(
                "{name}: 添付できる画像は {} です",
                ASSET_EXTS.join("・")
            )));
        }
        let meta = std::fs::metadata(src)
            .map_err(|e| Error::Invalid(format!("{}: 読めません（{e}）", src.display())))?;
        if !meta.is_file() {
            return Err(Error::Invalid(format!(
                "{}: ファイルではありません",
                src.display()
            )));
        }
        if meta.len() > ASSET_MAX_BYTES {
            return Err(Error::Invalid(format!(
                "{name}: 大きすぎます（{}。1 枚 {} まで）",
                size_text(meta.len()),
                size_text(ASSET_MAX_BYTES)
            )));
        }
        let bytes = std::fs::read(src)
            .map_err(|e| Error::Invalid(format!("{}: 読めません（{e}）", src.display())))?;
        if bytes.len() as u64 > ASSET_MAX_BYTES {
            return Err(Error::Invalid(format!("{name}: 大きすぎます")));
        }
        if !looks_like(&ext, &bytes) {
            return Err(Error::Invalid(format!(
                "{name}: 中身が {ext} の画像ではありません"
            )));
        }
        let a = Attachment {
            name,
            sha256: sha256_hex(&bytes),
            size: bytes.len() as u64,
            ext,
            source: src.to_string_lossy().into_owned(),
        };
        let dst = self.asset_path(&a)?;
        if !dst.exists() {
            let dir = self.assets_dir()?;
            std::fs::create_dir_all(&dir)
                .map_err(|e| Error::Invalid(format!("画像の写しの場所を作れません（{e}）")))?;
            let tmp = dir.join(format!(".{}.tmp", a.sha256));
            std::fs::write(&tmp, &bytes)
                .and_then(|_| std::fs::rename(&tmp, &dst))
                .map_err(|e| Error::Invalid(format!("画像を写せません（{e}）")))?;
        }
        Ok(a)
    }

    /// 送る前に写しを読み直し、承認したときの中身（sha256）と同じかを確かめる。
    pub fn read_asset(&self, a: &Attachment) -> Result<Vec<u8>> {
        let p = self.asset_path(a)?;
        let b = std::fs::read(&p)
            .map_err(|e| Error::Invalid(format!("{}: 画像の写しを読めません（{e}）", a.name)))?;
        if sha256_hex(&b) != a.sha256 {
            return Err(Error::Invalid(format!(
                "{}: 画像の写しが承認したときと変わっています（送りません）",
                a.name
            )));
        }
        Ok(b)
    }

    /// 上げた結果を下書きに記録する（送り直しで上げ直さないため・片付けの一覧のため）。
    pub fn set_pr_draft_assets(&self, id: i64, up: &Uploaded) -> Result<()> {
        self.conn.execute(
            "UPDATE pr_drafts SET assets = ?2, updated_at = ?3 WHERE id = ?1",
            rusqlite::params![id, serde_json::to_string(up).unwrap_or_default(), now_ms()],
        )?;
        Ok(())
    }

    /// 送った本文（画像の URL を埋めたもの）を下書きに残す（会話欄の「ccc2 が送った」の見分けに使う）。
    pub fn set_pr_draft_sent_body(&self, id: i64, body: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE pr_drafts SET body = ?2, updated_at = ?3 WHERE id = ?1",
            rusqlite::params![id, body, now_ms()],
        )?;
        Ok(())
    }

    /// 画像を上げた ref の一覧（片付け用。Project を絞らなければすべて）。
    pub fn pr_asset_refs(&self, feature_id: Option<i64>) -> Result<Vec<(PrDraft, Uploaded)>> {
        let drafts = match feature_id {
            Some(f) => self.list_pr_drafts(f)?,
            None => self.all_pr_drafts()?,
        };
        Ok(drafts
            .into_iter()
            .filter_map(|d| {
                let up = d.assets.clone()?;
                Some((d, up))
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n0000IHDR";

    fn att(name: &str) -> Attachment {
        Attachment {
            name: name.into(),
            sha256: "0".into(),
            size: 2048,
            ext: "png".into(),
            source: String::new(),
        }
    }

    #[test]
    fn embed_replaces_names_and_numbers_and_appends_the_rest() {
        let atts = vec![att("before.png"), att("after.png"), att("c.png")];
        let urls: Vec<String> = ["U1", "U2", "U3"].iter().map(|s| s.to_string()).collect();
        let body = "前: ![前](attachment:before.png)\n後: ![後](attachment:2)";
        assert_eq!(
            embed(body, &atts, &urls),
            "前: ![前](U1)\n後: ![後](U2)\n\n![c.png](U3)"
        );
        // 本文に無ければ末尾に。空の本文なら画像だけ
        assert_eq!(embed("", &atts[..1], &urls), "![before.png](U1)");
        // attachment:1 は attachment:10 の頭を食わない・知らない名前は残す
        let many: Vec<Attachment> = (1..=10).map(|i| att(&format!("p{i}.png"))).collect();
        let us: Vec<String> = (1..=10).map(|i| format!("U{i}")).collect();
        let out = embed(
            "![](attachment:10) ![](attachment:1) attachment:zz.png",
            &many,
            &us,
        );
        assert!(
            out.starts_with("![](U10) ![](U1) attachment:zz.png"),
            "{out}"
        );
        assert!(out.contains("![p2.png](U2)"));
        assert!(!out.contains("![p1.png]"));
        // 名前の頭が同じ別の名前（a.png と aa.png）
        let ab = vec![att("a.png"), att("aa.png")];
        let out = embed("attachment:aa.png / attachment:a.png", &ab, &urls[..2]);
        assert_eq!(out, "U2 / U1");
    }

    #[test]
    fn upload_names_are_safe() {
        assert_eq!(upload_name(0, &att("画面 前.png")), "1-image.png");
        let mut a = att("shot-01_a.b.png");
        a.ext = "png".into();
        assert_eq!(upload_name(2, &a), "3-shot-01_a_b.png");
    }

    #[test]
    fn store_checks_type_size_and_keeps_a_copy() {
        let dir = tempfile::tempdir().unwrap();
        let board = Board::open(&dir.path().join("board.db")).unwrap();
        let src = dir.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        let ok = src.join("before.png");
        std::fs::write(&ok, PNG).unwrap();
        let a = board.store_asset(&ok).unwrap();
        assert_eq!(a.name, "before.png");
        assert_eq!(a.size, PNG.len() as u64);
        assert_eq!(a.sha256, sha256_hex(PNG));
        let copy = board.asset_path(&a).unwrap();
        // board.db の隣（一時ディレクトリは /private を付けた形で返ることがあるので、親の名前で見る）
        assert!(copy.parent().unwrap().ends_with(ASSET_DIR));
        assert_eq!(
            copy.parent()
                .unwrap()
                .parent()
                .unwrap()
                .canonicalize()
                .unwrap(),
            dir.path().canonicalize().unwrap()
        );
        // 元を消しても・書き換えても、写しは承認したときのまま
        std::fs::write(&ok, b"\x89PNG\r\n\x1a\nchanged").unwrap();
        assert_eq!(board.read_asset(&a).unwrap(), PNG);
        // 写しが書き換わったら送らない
        std::fs::write(&copy, b"\x89PNG\r\n\x1a\nevil").unwrap();
        let e = board.read_asset(&a).unwrap_err().to_string();
        assert!(e.contains("変わっています"), "{e}");
        // 拡張子・中身・大きさ
        let txt = src.join("a.txt");
        std::fs::write(&txt, "x").unwrap();
        assert!(board.store_asset(&txt).is_err());
        let fake = src.join("fake.png");
        std::fs::write(&fake, "not a png").unwrap();
        let e = board.store_asset(&fake).unwrap_err().to_string();
        assert!(e.contains("中身が png"), "{e}");
        let big = src.join("big.png");
        let mut b = PNG.to_vec();
        b.resize(ASSET_MAX_BYTES as usize + 1, 0);
        std::fs::write(&big, b).unwrap();
        let e = board.store_asset(&big).unwrap_err().to_string();
        assert!(e.contains("大きすぎます"), "{e}");
        assert!(looks_like("jpg", &[0xFF, 0xD8, 0xFF, 0xE0]));
        assert!(looks_like("gif", b"GIF89a.."));
        assert!(looks_like("webp", b"RIFF\0\0\0\0WEBPVP8 "));
        assert!(!looks_like("webp", b"RIFF\0\0\0\0WAVE"));
    }

    #[test]
    fn drafts_keep_attachments_and_upload_results() {
        let dir = tempfile::tempdir().unwrap();
        let board = Board::open(&dir.path().join("board.db")).unwrap();
        let p = board
            .create_project(&NewProject {
                name: "demo".into(),
                dir: dir.path().to_string_lossy().into_owned(),
                ..Default::default()
            })
            .unwrap();
        let f = board
            .add_feature(&NewFeature {
                project_id: Some(p.id),
                repo: dir.path().to_string_lossy().into_owned(),
                name: "feat/x".into(),
                ..Default::default()
            })
            .unwrap();
        let png = dir.path().join("a.png");
        std::fs::write(&png, PNG).unwrap();
        let a = board.store_asset(&png).unwrap();
        // 画像だけ（本文が空）のコメントも置ける
        let d = board
            .add_pr_draft(&NewPrDraft {
                feature_id: f.id,
                kind: Some(DraftKind::Comment),
                attachments: vec![a.clone()],
                author: "t".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(d.attachments, vec![a.clone()]);
        assert!(d.assets.is_none());
        let up = Uploaded {
            method: "hidden_ref".into(),
            ref_name: "refs/ccc/assets/abc".into(),
            commit: "abc".into(),
            urls: vec!["U".into()],
        };
        board.set_pr_draft_assets(d.id, &up).unwrap();
        assert_eq!(board.get_pr_draft(d.id).unwrap().assets, Some(up.clone()));
        let refs = board.pr_asset_refs(Some(f.id)).unwrap();
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].1.ref_name, "refs/ccc/assets/abc");
        // 11 枚は断る
        let e = board
            .add_pr_draft(&NewPrDraft {
                feature_id: f.id,
                kind: Some(DraftKind::Comment),
                body: "x".into(),
                attachments: vec![a; ASSET_MAX_COUNT + 1],
                author: "t".into(),
                ..Default::default()
            })
            .unwrap_err();
        assert!(e.to_string().contains("多すぎます"));
        // 返信の書き直しは添付も入れ替え、上げた結果を捨てる
        let r1 = board
            .add_pr_draft(&NewPrDraft {
                feature_id: f.id,
                kind: Some(DraftKind::Reply),
                thread_id: Some(1),
                body: "v1".into(),
                attachments: vec![board.get_pr_draft(d.id).unwrap().attachments[0].clone()],
                author: "t".into(),
                ..Default::default()
            })
            .unwrap();
        board.set_pr_draft_assets(r1.id, &up).unwrap();
        let r2 = board
            .add_pr_draft(&NewPrDraft {
                feature_id: f.id,
                kind: Some(DraftKind::Reply),
                thread_id: Some(1),
                body: "v2".into(),
                author: "t".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(r2.id, r1.id);
        assert!(r2.attachments.is_empty());
        assert!(r2.assets.is_none());
    }
}

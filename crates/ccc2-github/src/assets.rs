//! PR の本文・返信・会話欄のコメントに埋める画像を GitHub に上げる（docs/ccc2-github-pr.md「画像の添付」）。
//!
//! 公式の API には、PR の説明欄へのドラッグと同じ「画像のアップロード」の口が無い（ブラウザのセッションが要る）。
//! そこで、上げ方を `AssetUploader` で差し替えられるようにし、既定は `HiddenRef`:
//! Git Data API（blobs → trees → commits → refs）で、親の無いコミットに画像だけを入れ、
//! 隠れた ref `refs/ccc/assets/<コミットの sha>` を作る。本文には `https://<host>/<owner>/<repo>/blob/<コミット>/<名前>?raw=true` を埋める。
//! - 作業のブランチ・main の履歴・ブランチの一覧を汚さない（refs/heads・refs/tags の外なので clone でも取られない）
//! - 要る権限は Contents: write（push・PR の作成と同じ）
//! - 名前がコミットの sha なので、同じ中身を上げ直しても重ならない（既にあれば作り直さない）
//! - private のリポジトリでも、URL は github.com を通るので、リポジトリを読める人にだけ見える見込み（本物の GitHub では未確かめ）

use crate::api::{Api, ApiError};
use crate::remote::Repo;
use base64::Engine;
use serde_json::json;

/// 上げる画像 1 枚。
pub struct AssetFile {
    /// コミットの中のファイルの名前（`1-before.png` など。`/` を含まない）
    pub name: String,
    pub bytes: Vec<u8>,
}

/// 上げた結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetUpload {
    /// 上げ方の名前（記録用）
    pub method: String,
    /// 作った ref（片付けで消すもの）
    pub ref_name: String,
    pub commit: String,
    /// `files` の順に、本文に埋める URL
    pub urls: Vec<String>,
}

/// 画像の上げ方（見えないなどで別の方法に替えるときは、これを実装したものを `Hub` に渡す）。
pub trait AssetUploader: Send + Sync {
    fn upload(
        &self,
        api: &Api<'_>,
        repo: &Repo,
        files: &[AssetFile],
        message: &str,
    ) -> Result<AssetUpload, String>;
}

/// 隠れた ref の頭。
pub const ASSET_REF_PREFIX: &str = "refs/ccc/assets/";

/// 既定の上げ方: 親の無いコミット＋隠れた ref `refs/ccc/assets/<コミット>`。
pub struct HiddenRef;

impl AssetUploader for HiddenRef {
    fn upload(
        &self,
        api: &Api<'_>,
        repo: &Repo,
        files: &[AssetFile],
        message: &str,
    ) -> Result<AssetUpload, String> {
        if files.is_empty() {
            return Err("上げる画像がありません".into());
        }
        let commit = orphan_commit(api, repo, files, message)?;
        let ref_name = format!("{ASSET_REF_PREFIX}{commit}");
        match api.post_json(
            &repo.rest("/git/refs"),
            &json!({"ref": ref_name, "sha": commit}),
        ) {
            Ok(_) => {}
            // 同じ中身を前に上げていれば、同じ名前の ref がもうある（中身も同じなのでそのまま使う）
            Err(ApiError::Rejected {
                status: 422,
                message,
            }) if message.to_ascii_lowercase().contains("already exists") => {}
            Err(e) => {
                return Err(format!(
                    "画像を置く ref（{ref_name}）を作れませんでした: {e}。GitHub が refs/heads・refs/tags の外の ref を受け付けないときは、上げ方を見えるブランチに替える必要があります"
                ));
            }
        }
        let urls = files
            .iter()
            .map(|f| blob_url(repo, &commit, &f.name))
            .collect();
        Ok(AssetUpload {
            method: "hidden_ref".into(),
            ref_name,
            commit,
            urls,
        })
    }
}

/// 画像だけを入れた、親の無いコミットを作る（blobs → trees → commits）。コミットの sha を返す。
pub fn orphan_commit(
    api: &Api<'_>,
    repo: &Repo,
    files: &[AssetFile],
    message: &str,
) -> Result<String, String> {
    let mut tree = vec![];
    for f in files {
        if f.name.is_empty() || f.name.contains('/') || f.name.starts_with('.') {
            return Err(format!("画像の名前が使えません: {}", f.name));
        }
        let b64 = base64::engine::general_purpose::STANDARD.encode(&f.bytes);
        let v = api
            .post_json(
                &repo.rest("/git/blobs"),
                &json!({"content": b64, "encoding": "base64"}),
            )
            .map_err(|e| format!("画像（{}）を上げられませんでした: {e}{}", f.name, hint(&e)))?;
        let sha = v["sha"]
            .as_str()
            .ok_or("GitHub の応答に blob の sha がありません")?;
        tree.push(json!({"path": f.name, "mode": "100644", "type": "blob", "sha": sha}));
    }
    let v = api
        .post_json(&repo.rest("/git/trees"), &json!({"tree": tree}))
        .map_err(|e| format!("画像の tree を作れませんでした: {e}"))?;
    let tree_sha = v["sha"]
        .as_str()
        .ok_or("GitHub の応答に tree の sha がありません")?;
    let v = api
        .post_json(
            &repo.rest("/git/commits"),
            &json!({"message": message, "tree": tree_sha, "parents": []}),
        )
        .map_err(|e| format!("画像のコミットを作れませんでした: {e}"))?;
    let commit = v["sha"]
        .as_str()
        .filter(|s| s.len() >= 7 && s.chars().all(|c| c.is_ascii_hexdigit()))
        .ok_or("GitHub の応答にコミットの sha がありません")?;
    Ok(commit.to_string())
}

/// 権限が足りないときの添え書き。
fn hint(e: &ApiError) -> &'static str {
    if matches!(e, ApiError::Forbidden { .. } | ApiError::NotFound) {
        "（画像を上げるには、トークンに Contents: write が要ります）"
    } else {
        ""
    }
}

/// コミットの中のファイルを、ブラウザで見られる URL にする（private でもリポジトリを読める人に見える見込みの形）。
pub fn blob_url(repo: &Repo, commit: &str, name: &str) -> String {
    format!(
        "https://{}/{}/{}/blob/{commit}/{}?raw=true",
        repo.host,
        repo.owner,
        repo.name,
        encode_path(name)
    )
}

/// URL のパスの 1 つの部分として使えるようにする（英数字と `-_.` 以外を %XX に）。
fn encode_path(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

//! 制御の socket（`accounts/<ID>/gw/control.sock`、所有者だけ）。1 行の JSON の要求に 1 行の JSON で答える。
//!
//! | op | 中身 | 答え |
//! |---|---|---|
//! | `status` | — | 状態（`Status`。値は含まない） |
//! | `reconnect` | `server`（`<plugin>/<server>`） | `text`（つなぎ直した後の状態） |
//! | `consent` | `server`・`forget`（認証のやり直し） | `url`（人間がブラウザで開く認可の URL） |
//! | `finish` | `url`（戻り先の URL を貼り戻したもの） | `server` |
//! | `reload` | — | 台帳・選びを読み直した後の状態 |
//! | `stop` | — | 止まる |
//!
//! 答えに値（トークン・鍵）は入れない。

use crate::gateway::Gateway;
use crate::model::{ServerDef, ServerKey};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// 台帳・選びから定義を作り直す関数（ccc2 が渡す）。設定を読めなければ None（サーバーはそのまま）。
pub type Reload = Arc<dyn Fn() -> Option<Vec<ServerDef>> + Send + Sync>;

/// 待ち受ける（このタスクは gateway と同じだけ生きる）。`on_stop` は `stop` を受けたときに呼ぶ。
pub async fn serve(
    path: &Path,
    gw: Gateway,
    reload: Reload,
    on_stop: Arc<dyn Fn() + Send + Sync>,
) -> std::io::Result<()> {
    let _ = std::fs::remove_file(path);
    if let Some(d) = path.parent() {
        ccc2_perm::create_dir_all(d)?;
    }
    let l = tokio::net::UnixListener::bind(path)?;
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    loop {
        let Ok((stream, _)) = l.accept().await else {
            continue;
        };
        let (gw, reload, on_stop) = (gw.clone(), reload.clone(), on_stop.clone());
        tokio::spawn(async move {
            let (r, mut w) = stream.into_split();
            let mut lines = BufReader::new(r).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let req: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
                let stop = req["op"] == "stop";
                let ans = answer(&gw, &reload, &req).await;
                let _ = w.write_all(format!("{ans}\n").as_bytes()).await;
                if stop {
                    on_stop();
                }
            }
        });
    }
}

fn server_of(req: &Value) -> Result<ServerKey, String> {
    req["server"]
        .as_str()
        .and_then(ServerKey::parse)
        .ok_or_else(|| "server（<plugin>/<server>）がありません".to_string())
}

async fn answer(gw: &Gateway, reload: &Reload, req: &Value) -> Value {
    let r: Result<Value, String> = async {
        match req["op"].as_str().unwrap_or("") {
            "status" => Ok(serde_json::to_value(gw.status()).unwrap_or_default()),
            "reconnect" => {
                let k = server_of(req)?;
                Ok(json!({"text": gw.reconnect(&k).await?}))
            }
            "consent" => {
                let k = server_of(req)?;
                let url = gw
                    .start_consent(&k, req["forget"].as_bool().unwrap_or(false))
                    .await?;
                Ok(json!({"url": url}))
            }
            "finish" => {
                let u = req["url"].as_str().unwrap_or("");
                let q = u.split_once('?').map(|(_, q)| q).unwrap_or(u);
                let k = gw.finish_consent(q).await?;
                Ok(json!({"server": k.label()}))
            }
            "reload" => {
                let r = reload.clone();
                let defs = tokio::task::spawn_blocking(move || r())
                    .await
                    .map_err(|_| "読み直せません".to_string())?
                    .ok_or("設定を読めません（サーバーはそのままにしました）")?;
                gw.set_servers(defs).await;
                Ok(serde_json::to_value(gw.status()).unwrap_or_default())
            }
            "stop" => Ok(json!({"stopping": true})),
            _ => Err("知らない操作です".into()),
        }
    }
    .await;
    match r {
        Ok(v) => json!({"ok": true, "result": v}),
        Err(e) => json!({"ok": false, "error": e}),
    }
}

/// 制御の socket に 1 つ頼む（GUI・ccc2-mcp から。同期）。
pub fn call(path: &Path, req: &Value, timeout: Duration) -> Result<Value, String> {
    use std::io::{BufRead, Write};
    let mut s = std::os::unix::net::UnixStream::connect(path)
        .map_err(|_| "gateway が動いていません".to_string())?;
    let _ = s.set_read_timeout(Some(timeout));
    let _ = s.set_write_timeout(Some(timeout));
    s.write_all(format!("{req}\n").as_bytes())
        .map_err(|_| "gateway に送れません".to_string())?;
    let mut line = String::new();
    std::io::BufReader::new(s)
        .read_line(&mut line)
        .map_err(|_| "gateway から答えがありません".to_string())?;
    let v: Value =
        serde_json::from_str(&line).map_err(|_| "gateway の答えを読めません".to_string())?;
    if v["ok"].as_bool() == Some(true) {
        Ok(v["result"].clone())
    } else {
        Err(v["error"].as_str().unwrap_or("失敗しました").to_string())
    }
}

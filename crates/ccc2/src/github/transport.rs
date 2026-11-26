//! GitHub への HTTPS（ccc2-relay の fetch。Slack の通知と同じ CA の一覧で証明書を確かめる）。

use ccc2_github::http::{Request, Response, Transport, TransportError};
use std::time::Duration;

pub struct Https;

const TIMEOUT: Duration = Duration::from_secs(30);

fn roots() -> ccc2_relay::Roots {
    let mut files = ccc2_relay::system_root_files(|k| std::env::var_os(k));
    for p in crate::config::extra_ca_certs_at(&crate::config::root()) {
        if !files.contains(&p) {
            files.push(p);
        }
    }
    ccc2_relay::Roots::Files(files)
}

impl Transport for Https {
    fn send(&self, req: &Request) -> Result<Response, TransportError> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| "通信の準備ができません".to_string())?;
        let r = rt
            .block_on(ccc2_relay::fetch::fetch(
                req.method.as_str(),
                &req.url,
                &req.headers,
                req.body.clone().map(String::into_bytes),
                roots(),
                TIMEOUT,
            ))
            .map_err(|e| e.to_string())?;
        Ok(Response {
            status: r.status,
            headers: r.headers,
            body: r.body,
        })
    }
}

//! 中継を、偽の上流と偽の claude（rustls の利用者）でつないで確かめる。

use super::*;
use bytes::Bytes;
use http::{Request, Response, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper_util::rt::TokioIo;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;

const CANARY: &str = "sk-ccc2-canary-7f3a91";

const SSE: &str = "data: {\"type\":\"message_start\",\"message\":{\"model\":\"m\",\"usage\":{\"input_tokens\":3}}}\n\n\
data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"やあ\"}}\n\n\
data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":7}}\n\n\
data: {\"type\":\"message_stop\"}\n\n";

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// 届いたリクエスト（パス・Host・Authorization・本文）。
type Seen = Arc<Mutex<Vec<(String, String, String, String)>>>;

/// 偽の上流。`redirect` なら 307 を返す。
async fn fake_upstream(certs: &cert::Certs, redirect: bool) -> (u16, Seen) {
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![
                CertificateDer::from(certs.server_der.clone()),
                CertificateDer::from(certs.ca_der.clone()),
            ],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(certs.server_key.clone())),
        )
        .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(cfg));
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen: Seen = Arc::default();
    let s2 = seen.clone();
    tokio::spawn(async move {
        loop {
            let (tcp, _) = listener.accept().await.unwrap();
            let acceptor = acceptor.clone();
            let seen = s2.clone();
            tokio::spawn(async move {
                let Ok(tls) = acceptor.accept(tcp).await else {
                    return;
                };
                let svc = hyper::service::service_fn(move |req: Request<hyper::body::Incoming>| {
                    let seen = seen.clone();
                    async move {
                        let h = |n: &str| {
                            req.headers()
                                .get(n)
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or("")
                                .to_string()
                        };
                        let (path, host, auth) =
                            (req.uri().to_string(), h("host"), h("authorization"));
                        let body = req.into_body().collect().await.unwrap().to_bytes();
                        seen.lock().unwrap().push((
                            path,
                            host,
                            auth,
                            String::from_utf8_lossy(&body).to_string(),
                        ));
                        let r = if redirect {
                            Response::builder()
                                .status(307)
                                .header("location", "https://elsewhere.invalid/v1/messages")
                                .body(Full::new(Bytes::new()))
                        } else {
                            Response::builder()
                                .header("content-type", "text/event-stream")
                                .body(Full::new(Bytes::from_static(SSE.as_bytes())))
                        };
                        Ok::<_, std::convert::Infallible>(r.unwrap())
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(tls), svc)
                    .await;
            });
        }
    });
    (port, seen)
}

#[derive(Default)]
struct Record(Mutex<Vec<(u64, Delta)>>);

impl Sink for Record {
    fn on_delta(&self, id: u64, d: Delta) {
        self.0.lock().unwrap().push((id, d));
    }
}

fn pem_to_der(pem: &str) -> Vec<u8> {
    let b64: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
    const T: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = vec![];
    let (mut acc, mut bits) = (0u32, 0);
    for c in b64.chars().filter(|c| *c != '=') {
        acc = acc << 6 | T.find(c).unwrap() as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

/// claude の代わり: `ca_pem` だけを信頼して中継にリクエストを送る。
async fn send(
    port: u16,
    ca_pem: &str,
    path: &str,
) -> Result<(StatusCode, String), Box<dyn std::error::Error>> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut store = rustls::RootCertStore::empty();
    store.add(pem_to_der(ca_pem).into())?;
    let cfg = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_root_certificates(store)
        .with_no_client_auth();
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
    let tls = tokio_rustls::TlsConnector::from(Arc::new(cfg))
        .connect("127.0.0.1".try_into()?, tcp)
        .await?;
    let (mut s, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tls)).await?;
    tokio::spawn(conn);
    let req = Request::post(path)
        .header("host", format!("127.0.0.1:{port}"))
        .header("authorization", format!("Bearer {CANARY}"))
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from_static(b"{\"stream\":true}")))?;
    let res = s.send_request(req).await?;
    let status = res.status();
    let body = res.into_body().collect().await?.to_bytes();
    Ok((status, String::from_utf8_lossy(&body).to_string()))
}

async fn relay_to(
    up_port: u16,
    up_ca: &[u8],
    prefix: &str,
) -> (Relay, Arc<Record>, tokio::task::JoinHandle<()>) {
    let sink = Arc::new(Record::default());
    let up = Upstream::parse(&format!("https://127.0.0.1:{up_port}{prefix}")).unwrap();
    let (relay, task) = start(up, Roots::Only(vec![up_ca.to_vec()]), sink.clone(), now())
        .await
        .unwrap();
    (relay, sink, task)
}

fn path_of(relay: &Relay) -> String {
    relay
        .base_url()
        .split_once(&format!(":{}", relay.port))
        .unwrap()
        .1
        .to_string()
}

#[tokio::test]
async fn passes_requests_through_and_reads_the_stream() {
    let up_certs = cert::generate(now()).unwrap();
    let (up_port, seen) = fake_upstream(&up_certs, false).await;
    let (relay, sink, _t) = relay_to(up_port, &up_certs.ca_der, "/base").await;
    let base = path_of(&relay);
    let (status, body) = send(
        relay.port,
        &relay.ca_pem,
        &format!("{base}/v1/messages?beta=true"),
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, SSE, "応答はそのまま流れる");
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    let (path, host, auth, req_body) = &seen[0];
    assert_eq!(
        path, "/base/v1/messages?beta=true",
        "合言葉を外し、上流のパスに付ける"
    );
    assert_eq!(host, &format!("127.0.0.1:{up_port}"));
    assert_eq!(
        auth,
        &format!("Bearer {CANARY}"),
        "認証のヘッダーは変えずに渡す"
    );
    assert_eq!(req_body, "{\"stream\":true}");
    let got = sink.0.lock().unwrap().clone();
    let ds: Vec<Delta> = got.iter().map(|(_, d)| d.clone()).collect();
    assert!(ds.contains(&Delta::Text("やあ".into())));
    assert!(ds.contains(&Delta::Output(7)));
    assert_eq!(ds.iter().filter(|d| **d == Delta::Stop).count(), 1);
    // 写し取ったものに認証の値は入らない
    assert!(!format!("{got:?}").contains(CANARY));
}

#[tokio::test]
async fn wrong_secret_reaches_nothing() {
    let up_certs = cert::generate(now()).unwrap();
    let (up_port, seen) = fake_upstream(&up_certs, false).await;
    let (relay, _sink, _t) = relay_to(up_port, &up_certs.ca_der, "").await;
    for path in ["/v1/messages", "/a/00/v1/messages", "/a/"] {
        let (status, body) = send(relay.port, &relay.ca_pem, path).await.unwrap();
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert!(!body.contains("127.0.0.1"));
    }
    assert!(seen.lock().unwrap().is_empty(), "上流には何も流れない");
}

#[tokio::test]
async fn untrusted_upstream_fails_without_leaking_the_url() {
    let up_certs = cert::generate(now()).unwrap();
    let (up_port, seen) = fake_upstream(&up_certs, false).await;
    // OS の信頼する CA では、偽の上流（自己署名の CA）を信頼しない
    let up = Upstream::parse(&format!("https://127.0.0.1:{up_port}/secret-path")).unwrap();
    let roots = Roots::Files(crate::system_root_files(|_| None));
    let (relay, _t) = start(up, roots, Arc::new(Record::default()), now())
        .await
        .unwrap();
    let base = path_of(&relay);
    let (status, body) = send(relay.port, &relay.ca_pem, &format!("{base}/v1/messages"))
        .await
        .unwrap();
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    // 証明書を信頼できないときは、NODE_EXTRA_CA_CERTS の設定を案内する
    assert_eq!(body, crate::UNTRUSTED_UPSTREAM);
    assert!(body.contains("NODE_EXTRA_CA_CERTS"));
    assert!(!body.contains("secret-path"));
    assert!(seen.lock().unwrap().is_empty());
}

/// NODE_EXTRA_CA_CERTS などで渡した PEM のファイルの CA で、上流を信頼できる（キーチェーンは使わない）。
#[tokio::test]
async fn trusts_the_ca_given_in_a_pem_file() {
    let up_certs = cert::generate(now()).unwrap();
    let (up_port, seen) = fake_upstream(&up_certs, false).await;
    let dir = tempfile::tempdir().unwrap();
    let pem = dir.path().join("company-ca.pem");
    std::fs::write(&pem, &up_certs.ca_pem).unwrap();
    let files =
        crate::system_root_files(|k| (k == "NODE_EXTRA_CA_CERTS").then(|| pem.clone().into()));
    let up = Upstream::parse(&format!("https://127.0.0.1:{up_port}/base")).unwrap();
    let (relay, _t) = start(up, Roots::Files(files), Arc::new(Record::default()), now())
        .await
        .unwrap();
    let base = path_of(&relay);
    let (status, _) = send(relay.port, &relay.ca_pem, &format!("{base}/v1/messages"))
        .await
        .unwrap();
    assert_eq!(status, StatusCode::OK);
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[test]
fn root_files_are_the_system_bundle_and_the_files_the_user_named() {
    use std::path::PathBuf;
    assert_eq!(
        crate::system_root_files(|_| None),
        [PathBuf::from(crate::SYSTEM_CERT_FILE)]
    );
    let got = crate::system_root_files(|k| match k {
        "SSL_CERT_FILE" => Some("/a.pem".into()),
        "NODE_EXTRA_CA_CERTS" => Some("/b.pem".into()),
        _ => None,
    });
    assert_eq!(
        got,
        [
            PathBuf::from(crate::SYSTEM_CERT_FILE),
            "/a.pem".into(),
            "/b.pem".into()
        ]
    );
}

#[tokio::test]
async fn redirects_are_not_followed() {
    let up_certs = cert::generate(now()).unwrap();
    let (up_port, seen) = fake_upstream(&up_certs, true).await;
    let (relay, _sink, _t) = relay_to(up_port, &up_certs.ca_der, "").await;
    let base = path_of(&relay);
    let (status, _) = send(relay.port, &relay.ca_pem, &format!("{base}/v1/messages"))
        .await
        .unwrap();
    assert_eq!(status.as_u16(), 307, "そのまま返す");
    assert_eq!(seen.lock().unwrap().len(), 1, "追わない");
}

#[tokio::test]
async fn claude_refuses_a_relay_with_another_certificate() {
    let up_certs = cert::generate(now()).unwrap();
    let (up_port, seen) = fake_upstream(&up_certs, false).await;
    let (real, _s1, _t1) = relay_to(up_port, &up_certs.ca_der, "").await;
    let (fake, _s2, _t2) = relay_to(up_port, &up_certs.ca_der, "").await;
    // 本物の CA だけを信頼する claude が、ポートを奪った偽物（別の証明書）につなぐと、送る前に失敗する
    let base = path_of(&fake);
    assert!(
        send(fake.port, &real.ca_pem, &format!("{base}/v1/messages"))
            .await
            .is_err()
    );
    assert!(seen.lock().unwrap().is_empty());
}

/// 127.0.0.1 の偽の Webhook（平文の HTTP）。受けた要求の本文を返し、`status` で答える。
async fn fake_webhook(status: u16) -> (String, Arc<Mutex<Vec<(String, String)>>>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let got: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
    let g = got.clone();
    tokio::spawn(async move {
        loop {
            let Ok((s, _)) = l.accept().await else { return };
            let g = g.clone();
            tokio::spawn(async move {
                let svc = hyper::service::service_fn(move |req: Request<hyper::body::Incoming>| {
                    let g = g.clone();
                    async move {
                        let ct = req
                            .headers()
                            .get("content-type")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("")
                            .to_string();
                        let body = req.into_body().collect().await.unwrap().to_bytes();
                        g.lock()
                            .unwrap()
                            .push((ct, String::from_utf8_lossy(&body).into_owned()));
                        Ok::<_, std::convert::Infallible>(
                            Response::builder()
                                .status(StatusCode::from_u16(status).unwrap())
                                .body(Full::new(Bytes::from_static(b"ok")))
                                .unwrap(),
                        )
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(s), svc)
                    .await;
            });
        }
    });
    (format!("http://{addr}/services/T000/B000/secretpart"), got)
}

fn any_roots() -> Roots {
    Roots::Files(vec![std::path::PathBuf::from(SYSTEM_CERT_FILE)])
}

#[tokio::test]
async fn webhook_posts_json_to_fake_server() {
    let (url, got) = fake_webhook(200).await;
    let code = webhook::post_json(
        &url,
        r#"{"text":"[A] p の #1 が完了"}"#.into(),
        any_roots(),
        std::time::Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert_eq!(code, 200);
    let got = got.lock().unwrap().clone();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].0, "application/json");
    assert_eq!(got[0].1, r#"{"text":"[A] p の #1 が完了"}"#);
}

/// 失敗の文に URL（の秘密の部分）が入らない
#[tokio::test]
async fn webhook_errors_do_not_contain_the_url() {
    let (url, _) = fake_webhook(403).await;
    let e = webhook::post_json(
        &url,
        "{}".into(),
        any_roots(),
        std::time::Duration::from_secs(5),
    )
    .await
    .unwrap_err();
    assert_eq!(e, webhook::PostError::Status(403));
    // つながらない先（空いているポートを閉じて使う）
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let dead = format!("http://{}/services/T/B/secretpart", l.local_addr().unwrap());
    drop(l);
    let e2 = webhook::post_json(
        &dead,
        "{}".into(),
        any_roots(),
        std::time::Duration::from_secs(5),
    )
    .await
    .unwrap_err();
    assert_eq!(e2, webhook::PostError::Connect);
    for e in [e, e2, webhook::PostError::BadUrl] {
        let s = format!("{e} {e:?}");
        assert!(!s.contains("secretpart") && !s.contains("127.0.0.1"), "{s}");
    }
    assert_eq!(
        webhook::post_json(
            "ftp://x/y",
            "{}".into(),
            any_roots(),
            std::time::Duration::from_secs(1)
        )
        .await
        .unwrap_err(),
        webhook::PostError::BadUrl
    );
}

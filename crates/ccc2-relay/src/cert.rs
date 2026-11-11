//! 中継の TLS 証明書を、起動のたびにメモリの中だけで作る。
//!
//! - 使い捨ての CA を作り、その CA で `127.0.0.1` 用のサーバー証明書に署名する
//! - CA の秘密鍵は署名した直後に捨てる（この CA で新しい証明書は二度と作れない）
//! - サーバー証明書の秘密鍵はメモリにだけ置く。ファイルに書くのは CA の証明書（公開してよい部分）だけで、
//!   claude には `NODE_EXTRA_CA_CERTS` で信頼させる
//!
//! 証明書を作る crate を増やさないよう、X.509 の DER は最小限の符号化を自前で書き、署名は ring で行う。

use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};

/// 作った証明書一式。
pub struct Certs {
    /// CA の証明書（PEM）。claude に信頼させる
    pub ca_pem: String,
    /// サーバー証明書（DER）
    pub server_der: Vec<u8>,
    /// CA の証明書（DER）。サーバーは証明書の連なりとして一緒に出す
    pub ca_der: Vec<u8>,
    /// サーバー証明書の秘密鍵（PKCS#8 DER）。メモリの外へ出さない
    pub(crate) server_key: Vec<u8>,
}

impl Drop for Certs {
    fn drop(&mut self) {
        wipe(&mut self.server_key);
    }
}

/// メモリ上の秘密を 0 で塗りつぶす（最適化で消されないよう volatile で書く）。
pub(crate) fn wipe(b: &mut [u8]) {
    for x in b.iter_mut() {
        // SAFETY: 有効な &mut u8 への書き込み
        unsafe { std::ptr::write_volatile(x, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

#[derive(Debug)]
pub struct CertError(&'static str);

impl std::fmt::Display for CertError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "証明書を作れません: {}", self.0)
    }
}

impl std::error::Error for CertError {}

/// 証明書一式を作る。`now` は UNIX 時刻（秒）。
pub fn generate(now: i64) -> Result<Certs, CertError> {
    let rng = SystemRandom::new();
    let alg = &ECDSA_P256_SHA256_ASN1_SIGNING;
    let mut ca_pkcs8 = EcdsaKeyPair::generate_pkcs8(alg, &rng)
        .map_err(|_| CertError("鍵"))?
        .as_ref()
        .to_vec();
    let server_pkcs8 = EcdsaKeyPair::generate_pkcs8(alg, &rng)
        .map_err(|_| CertError("鍵"))?
        .as_ref()
        .to_vec();
    let ca_key = EcdsaKeyPair::from_pkcs8(alg, &ca_pkcs8, &rng).map_err(|_| CertError("鍵"))?;
    let server_key =
        EcdsaKeyPair::from_pkcs8(alg, &server_pkcs8, &rng).map_err(|_| CertError("鍵"))?;

    let ca_id = key_id(ca_key.public_key().as_ref());
    let server_id = key_id(server_key.public_key().as_ref());
    let not_before = now - 3600;
    let not_after = now + 10 * 365 * 86400;
    let ca_name = name("ccc2 relay CA (ephemeral)");
    let ca_tbs = tbs(
        &serial(&rng)?,
        &ca_name,
        &ca_name,
        not_before,
        not_after,
        ca_key.public_key().as_ref(),
        &[
            // basicConstraints: CA, pathLen 0（critical）
            ext(
                OID_BASIC_CONSTRAINTS,
                true,
                &seq(&[&der(0x01, &[0xff]), &der(0x02, &[0x00])]),
            ),
            // keyUsage: keyCertSign（critical）
            ext(OID_KEY_USAGE, true, &der(0x03, &[0x02, 0x04])),
            // subjectKeyIdentifier・authorityKeyIdentifier（厳密な検証で求められる）
            ext(OID_SUBJECT_KEY_ID, false, &der(0x04, &ca_id)),
            ext(OID_AUTHORITY_KEY_ID, false, &seq(&[&der(0x80, &ca_id)])),
        ],
    );
    let ca_der = sign(&ca_key, &rng, &ca_tbs)?;

    let server_tbs = tbs(
        &serial(&rng)?,
        &ca_name,
        &name("127.0.0.1"),
        not_before,
        not_after,
        server_key.public_key().as_ref(),
        &[
            // basicConstraints: CA ではない（critical）
            ext(OID_BASIC_CONSTRAINTS, true, &seq(&[])),
            // keyUsage: digitalSignature（critical）
            ext(OID_KEY_USAGE, true, &der(0x03, &[0x07, 0x80])),
            // extKeyUsage: serverAuth
            ext(OID_EXT_KEY_USAGE, false, &seq(&[&oid(OID_SERVER_AUTH)])),
            // subjectAltName: IP 127.0.0.1
            ext(
                OID_SUBJECT_ALT_NAME,
                false,
                &seq(&[&der(0x87, &[127, 0, 0, 1])]),
            ),
            ext(OID_SUBJECT_KEY_ID, false, &der(0x04, &server_id)),
            ext(OID_AUTHORITY_KEY_ID, false, &seq(&[&der(0x80, &ca_id)])),
        ],
    );
    let server_der = sign(&ca_key, &rng, &server_tbs)?;
    // CA の秘密鍵の元（PKCS#8）はここで塗りつぶす。鍵の組（ca_key）はこの関数を出ると消える
    wipe(&mut ca_pkcs8);

    Ok(Certs {
        ca_pem: pem("CERTIFICATE", &ca_der),
        server_der,
        ca_der,
        server_key: server_pkcs8,
    })
}

const OID_EC_PUBLIC_KEY: &[u64] = &[1, 2, 840, 10045, 2, 1];
const OID_P256: &[u64] = &[1, 2, 840, 10045, 3, 1, 7];
const OID_ECDSA_SHA256: &[u64] = &[1, 2, 840, 10045, 4, 3, 2];
const OID_COMMON_NAME: &[u64] = &[2, 5, 4, 3];
const OID_BASIC_CONSTRAINTS: &[u64] = &[2, 5, 29, 19];
const OID_KEY_USAGE: &[u64] = &[2, 5, 29, 15];
const OID_EXT_KEY_USAGE: &[u64] = &[2, 5, 29, 37];
const OID_SUBJECT_ALT_NAME: &[u64] = &[2, 5, 29, 17];
const OID_SERVER_AUTH: &[u64] = &[1, 3, 6, 1, 5, 5, 7, 3, 1];
const OID_SUBJECT_KEY_ID: &[u64] = &[2, 5, 29, 14];
const OID_AUTHORITY_KEY_ID: &[u64] = &[2, 5, 29, 35];

/// 鍵の識別子（公開鍵の SHA-256 の先頭 20 バイト。RFC 7093）。
fn key_id(public_key: &[u8]) -> Vec<u8> {
    ring::digest::digest(&ring::digest::SHA256, public_key).as_ref()[..20].to_vec()
}

/// 証明書の中身（TBSCertificate）。
fn tbs(
    serial: &[u8],
    issuer: &[u8],
    subject: &[u8],
    not_before: i64,
    not_after: i64,
    public_key: &[u8],
    exts: &[Vec<u8>],
) -> Vec<u8> {
    let ext_refs: Vec<&[u8]> = exts.iter().map(Vec::as_slice).collect();
    seq(&[
        // version v3
        &der(0xa0, &der(0x02, &[0x02])),
        &der(0x02, serial),
        &alg_ecdsa_sha256(),
        issuer,
        &seq(&[&time(not_before), &time(not_after)]),
        subject,
        &seq(&[
            &seq(&[&oid(OID_EC_PUBLIC_KEY), &oid(OID_P256)]),
            &bit_string(public_key),
        ]),
        &der(0xa3, &seq(&ext_refs)),
    ])
}

fn sign(key: &EcdsaKeyPair, rng: &SystemRandom, tbs: &[u8]) -> Result<Vec<u8>, CertError> {
    let sig = key.sign(rng, tbs).map_err(|_| CertError("署名"))?;
    Ok(seq(&[tbs, &alg_ecdsa_sha256(), &bit_string(sig.as_ref())]))
}

fn alg_ecdsa_sha256() -> Vec<u8> {
    seq(&[&oid(OID_ECDSA_SHA256)])
}

/// 正の 16 バイトの通し番号。
fn serial(rng: &SystemRandom) -> Result<Vec<u8>, CertError> {
    let mut b = [0u8; 16];
    rng.fill(&mut b).map_err(|_| CertError("乱数"))?;
    b[0] &= 0x7f;
    b[0] |= 0x01;
    Ok(b.to_vec())
}

fn name(cn: &str) -> Vec<u8> {
    let atv = seq(&[&oid(OID_COMMON_NAME), &der(0x0c, cn.as_bytes())]);
    seq(&[&der(0x31, &atv)])
}

fn ext(id: &[u64], critical: bool, value: &[u8]) -> Vec<u8> {
    if critical {
        seq(&[&oid(id), &der(0x01, &[0xff]), &der(0x04, value)])
    } else {
        seq(&[&oid(id), &der(0x04, value)])
    }
}

fn bit_string(b: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(b.len() + 1);
    v.push(0);
    v.extend_from_slice(b);
    der(0x03, &v)
}

fn seq(parts: &[&[u8]]) -> Vec<u8> {
    der(0x30, &parts.concat())
}

fn der(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut v = vec![tag];
    let n = content.len();
    if n < 0x80 {
        v.push(n as u8);
    } else {
        let bytes: Vec<u8> = n
            .to_be_bytes()
            .iter()
            .copied()
            .skip_while(|b| *b == 0)
            .collect();
        v.push(0x80 | bytes.len() as u8);
        v.extend(bytes);
    }
    v.extend_from_slice(content);
    v
}

fn oid(arcs: &[u64]) -> Vec<u8> {
    let mut v = vec![(arcs[0] * 40 + arcs[1]) as u8];
    for &a in &arcs[2..] {
        let mut stack = vec![(a & 0x7f) as u8];
        let mut x = a >> 7;
        while x > 0 {
            stack.push((x & 0x7f) as u8 | 0x80);
            x >>= 7;
        }
        stack.reverse();
        v.extend(stack);
    }
    der(0x06, &v)
}

/// UTCTime（2049 年まで）か GeneralizedTime。
fn time(secs: i64) -> Vec<u8> {
    let (y, mo, d, h, mi, s) = civil(secs);
    if (1950..2050).contains(&y) {
        der(
            0x17,
            format!("{:02}{mo:02}{d:02}{h:02}{mi:02}{s:02}Z", y % 100).as_bytes(),
        )
    } else {
        der(
            0x18,
            format!("{y:04}{mo:02}{d:02}{h:02}{mi:02}{s:02}Z").as_bytes(),
        )
    }
}

/// UNIX 時刻を (年, 月, 日, 時, 分, 秒) に（UTC）。
fn civil(secs: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    // Howard Hinnant の days_from_civil の逆
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = if m <= 2 { y + 1 } else { y };
    (
        y,
        m,
        d,
        (rem / 3600) as u32,
        (rem % 3600 / 60) as u32,
        (rem % 60) as u32,
    )
}

fn pem(label: &str, der: &[u8]) -> String {
    let b64 = base64(der);
    let mut out = format!("-----BEGIN {label}-----\n");
    for line in b64.as_bytes().chunks(64) {
        out.push_str(std::str::from_utf8(line).unwrap());
        out.push('\n');
    }
    out.push_str(&format!("-----END {label}-----\n"));
    out
}

fn base64(b: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16
            | (c.get(1).copied().unwrap_or(0) as u32) << 8
            | c.get(2).copied().unwrap_or(0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if c.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_dates() {
        assert_eq!(civil(0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(civil(951_782_400), (2000, 2, 29, 0, 0, 0));
        assert_eq!(civil(1_794_186_869), (2026, 11, 9, 1, 14, 29));
        assert_eq!(time(0), der(0x17, b"700101000000Z"));
        assert_eq!(
            time(2_524_608_000)[0],
            0x18,
            "2050 年以降は GeneralizedTime"
        );
    }

    #[test]
    fn der_lengths_and_oids() {
        assert_eq!(der(0x04, &[1, 2]), vec![0x04, 2, 1, 2]);
        let long = der(0x04, &[0u8; 300]);
        assert_eq!(&long[..4], &[0x04, 0x82, 0x01, 0x2c]);
        assert_eq!(
            oid(OID_ECDSA_SHA256),
            vec![0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02]
        );
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(base64(b"abc"), "YWJj");
    }

    /// claude（Node.js）は OpenSSL で証明書を確かめるので、openssl でも確かめる（無ければ飛ばす）。
    #[test]
    fn openssl_accepts_the_chain_for_127_0_0_1() {
        let Ok(out) = std::process::Command::new("openssl")
            .arg("version")
            .output()
        else {
            return;
        };
        if !out.status.success() {
            return;
        }
        let c = generate(1_794_186_869).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let ca = dir.path().join("ca.pem");
        let server = dir.path().join("server.pem");
        std::fs::write(&ca, &c.ca_pem).unwrap();
        std::fs::write(&server, pem("CERTIFICATE", &c.server_der)).unwrap();
        let out = std::process::Command::new("openssl")
            .args(["verify", "-x509_strict", "-purpose", "sslserver", "-CAfile"])
            .arg(&ca)
            .arg(&server)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).to_string()
            + &String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success() && text.contains("OK"), "{text}");
        // 証明書の中身に 127.0.0.1 の名前と、CA ではないことが入っている
        let out = std::process::Command::new("openssl")
            .args(["x509", "-noout", "-text", "-in"])
            .arg(&server)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains("IP Address:127.0.0.1"), "{text}");
        assert!(text.contains("CA:FALSE"), "{text}");
    }

    #[test]
    fn certificates_differ_each_time() {
        let a = generate(1_794_186_869).unwrap();
        let b = generate(1_794_186_869).unwrap();
        assert_ne!(a.ca_der, b.ca_der);
        assert!(a.ca_pem.starts_with("-----BEGIN CERTIFICATE-----\n"));
        assert!(!a.ca_pem.contains("PRIVATE"));
    }
}

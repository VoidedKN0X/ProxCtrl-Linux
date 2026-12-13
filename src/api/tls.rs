// SPDX-License-Identifier: GPL-3.0-only
//! Trust-on-first-use for servers with a self-signed certificate (Tls.kt): the user confirms the
//! certificate's SHA-256 fingerprint once, and from then on only that exact certificate (or one the
//! system trusts anyway) is accepted, for that server only.

use std::sync::{Arc, OnceLock};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use sha2::Digest;

/// The marker in the error when a pinned server shows another certificate.
pub const PIN_MISMATCH: &str = "certificate changed since you trusted it";

#[allow(deprecated)]
fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn roots() -> Arc<rustls::RootCertStore> {
    static ROOTS: OnceLock<Arc<rustls::RootCertStore>> = OnceLock::new();
    ROOTS
        .get_or_init(|| {
            let mut store = rustls::RootCertStore::empty();
            let native = rustls_native_certs::load_native_certs();
            for c in native.certs {
                let _ = store.add(c);
            }
            if store.is_empty() {
                store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            }
            Arc::new(store)
        })
        .clone()
}

pub fn sha256(cert: &[u8]) -> String {
    hex::encode(sha2::Sha256::digest(cert))
}

/// "ab12cd…" → "AB:12:CD:…" for showing to people.
pub fn pretty(hex: &str) -> String {
    hex.to_uppercase().as_bytes().chunks(2).map(|c| String::from_utf8_lossy(c).to_string()).collect::<Vec<_>>().join(":")
}

#[derive(Debug)]
struct Pinned {
    pin: Option<String>,
    system: Arc<rustls::client::WebPkiServerVerifier>,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(&self, end_entity: &CertificateDer<'_>, intermediates: &[CertificateDer<'_>], server_name: &ServerName<'_>, ocsp: &[u8], now: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
        if let Some(pin) = &self.pin {
            if sha256(end_entity.as_ref()).eq_ignore_ascii_case(pin) {
                return Ok(ServerCertVerified::assertion());
            }
        }
        match self.system.verify_server_cert(end_entity, intermediates, server_name, ocsp, now) {
            Ok(v) => Ok(v),
            Err(_) if self.pin.is_some() => Err(rustls::Error::General(PIN_MISMATCH.into())),
            Err(e) => Err(e),
        }
    }
    fn verify_tls12_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.system.verify_tls12_signature(message, cert, dss)
    }
    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.system.verify_tls13_signature(message, cert, dss)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.system.supported_verify_schemes()
    }
}

/// TLS for one server: the system's trusted certificates, plus `pin` for that server when set.
pub fn client_config(pin: Option<String>) -> rustls::ClientConfig {
    let system = rustls::client::WebPkiServerVerifier::builder_with_provider(roots(), provider()).build().expect("verifier");
    rustls::ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .expect("tls versions")
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Pinned { pin, system }))
        .with_no_client_auth()
}

#[derive(Debug)]
struct Capture(std::sync::Mutex<Option<Vec<u8>>>);

impl ServerCertVerifier for Capture {
    fn verify_server_cert(&self, end_entity: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
        if let Ok(mut c) = self.0.lock() {
            *c = Some(end_entity.as_ref().to_vec());
        }
        // Never accepted: the handshake stops as soon as the certificate is read.
        Err(rustls::Error::General("certificate captured".into()))
    }
    fn verify_tls12_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("not used".into()))
    }
    fn verify_tls13_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("not used".into()))
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        provider().signature_verification_algorithms.supported_schemes()
    }
}

/// Connects to `base` and returns the SHA-256 of the certificate it presents. Only the TLS handshake
/// runs, and it's aborted once the certificate arrives: no HTTP request, no API key or password is
/// ever sent to an unverified server. Blocking: call it on a worker thread.
pub fn fetch_leaf(base: &str) -> anyhow::Result<String> {
    use std::net::ToSocketAddrs;
    let u = url::Url::parse(base)?;
    anyhow::ensure!(u.scheme() == "https", "Only https addresses have a certificate");
    let host = u.host_str().ok_or_else(|| anyhow::anyhow!("no host"))?.trim_matches(|c| c == '[' || c == ']').to_string();
    let port = u.port_or_known_default().unwrap_or(443);
    let addr = (host.as_str(), port).to_socket_addrs()?.next().ok_or_else(|| anyhow::anyhow!("host not found"))?;
    let mut sock = std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_secs(15))?;
    sock.set_read_timeout(Some(std::time::Duration::from_secs(15)))?;
    sock.set_write_timeout(Some(std::time::Duration::from_secs(15)))?;
    let capture = Arc::new(Capture(std::sync::Mutex::new(None)));
    let cfg = rustls::ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(capture.clone())
        .with_no_client_auth();
    let name = ServerName::try_from(host.clone()).unwrap_or_else(|_| ServerName::try_from("localhost".to_string()).expect("name"));
    let mut conn = rustls::ClientConnection::new(Arc::new(cfg), name)?;
    // Fails on purpose once the certificate is captured.
    while conn.is_handshaking() {
        if conn.complete_io(&mut sock).is_err() {
            break;
        }
    }
    let cert = capture.0.lock().ok().and_then(|c| c.clone()).ok_or_else(|| anyhow::anyhow!("The server didn't present a certificate"))?;
    Ok(sha256(&cert))
}

/// What the user is asked to trust: the certificate as fetched (nothing was sent to the server).
#[derive(Clone, Debug)]
pub struct CertInfo {
    pub host: String,
    /// "CN=pve.lan, OU=PVE Cluster Node, O=Proxmox Virtual Environment" or "".
    pub subject: String,
    /// SHA-256, hex lower case.
    pub sha256: String,
}

/// Like [fetch_leaf], with the certificate's subject. Blocking: call it on a worker thread.
pub fn fetch_cert(base: &str) -> anyhow::Result<CertInfo> {
    use std::net::ToSocketAddrs;
    let u = url::Url::parse(base)?;
    anyhow::ensure!(u.scheme() == "https", "Only https addresses have a certificate");
    let host = u.host_str().ok_or_else(|| anyhow::anyhow!("no host"))?.trim_matches(|c| c == '[' || c == ']').to_string();
    let port = u.port_or_known_default().unwrap_or(443);
    let addr = (host.as_str(), port).to_socket_addrs()?.next().ok_or_else(|| anyhow::anyhow!("host not found"))?;
    let mut sock = std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_secs(10))?;
    sock.set_read_timeout(Some(std::time::Duration::from_secs(10)))?;
    sock.set_write_timeout(Some(std::time::Duration::from_secs(10)))?;
    let capture = Arc::new(Capture(std::sync::Mutex::new(None)));
    let cfg = rustls::ClientConfig::builder_with_provider(provider()).with_safe_default_protocol_versions()?.dangerous().with_custom_certificate_verifier(capture.clone()).with_no_client_auth();
    let name = ServerName::try_from(host.clone()).unwrap_or_else(|_| ServerName::try_from("localhost".to_string()).expect("name"));
    let mut conn = rustls::ClientConnection::new(Arc::new(cfg), name)?;
    while conn.is_handshaking() {
        if conn.complete_io(&mut sock).is_err() {
            break;
        }
    }
    let cert = capture.0.lock().ok().and_then(|c| c.clone()).ok_or_else(|| anyhow::anyhow!("no certificate"))?;
    Ok(CertInfo { host, subject: subject_of(&cert).unwrap_or_default(), sha256: sha256(&cert) })
}

/// One DER element: (tag, content, rest).
fn der(b: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let tag = *b.first()?;
    let l0 = *b.get(1)? as usize;
    let (len, hdr) = if l0 < 0x80 {
        (l0, 2)
    } else {
        let n = l0 & 0x7f;
        if n == 0 || n > 4 {
            return None;
        }
        let mut len = 0usize;
        for i in 0..n {
            len = (len << 8) | *b.get(2 + i)? as usize;
        }
        (len, 2 + n)
    };
    let content = b.get(hdr..hdr + len)?;
    Some((tag, content, &b[hdr + len..]))
}

/// The subject of a DER certificate as "CN=…, OU=…, O=…" (RFC 2253 order, most specific first).
fn subject_of(cert: &[u8]) -> Option<String> {
    let (_, certificate, _) = der(cert)?;
    let (_, mut tbs, _) = der(certificate)?;
    // [0] version (optional), serial, signature algorithm, issuer, validity, subject
    let (tag, _, rest) = der(tbs)?;
    if tag == 0xA0 {
        tbs = rest;
        let (_, _, r) = der(tbs)?;
        tbs = r;
    } else {
        tbs = rest;
    }
    for _ in 0..3 {
        let (_, _, r) = der(tbs)?;
        tbs = r;
    }
    let (_, mut name, _) = der(tbs)?;
    let mut parts = vec![];
    while !name.is_empty() {
        let (_, set, r) = der(name)?;
        name = r;
        let (_, atv, _) = der(set)?;
        let (_, oid, r2) = der(atv)?;
        let (_, value, _) = der(r2)?;
        let key = match oid {
            [0x55, 0x04, 0x03] => "CN",
            [0x55, 0x04, 0x0b] => "OU",
            [0x55, 0x04, 0x0a] => "O",
            [0x55, 0x04, 0x07] => "L",
            [0x55, 0x04, 0x08] => "ST",
            [0x55, 0x04, 0x06] => "C",
            _ => continue,
        };
        parts.push(format!("{key}={}", String::from_utf8_lossy(value)));
    }
    parts.reverse();
    Some(parts.join(","))
}

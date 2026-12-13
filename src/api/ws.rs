// SPDX-License-Identifier: GPL-3.0-only
//! A small WebSocket client (RFC 6455) for the consoles: Proxmox's vncwebsocket, opened from the app,
//! signed with the token or ticket and pinned to the server's certificate (ConsoleSession.kt). Binary
//! subprotocol, client frames masked, pings answered.

use std::sync::Arc;

use base64::Engine;
use rand::RngCore;
use sha1::Digest;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::{Pve, PveError};

pub trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

pub enum Message {
    Binary(Vec<u8>),
    Text(String),
    Close,
}

pub struct Reader {
    r: tokio::io::ReadHalf<Box<dyn Stream>>,
    /// Pongs to send (the writer task picks them up).
    pong: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
}

pub struct Writer {
    w: tokio::io::WriteHalf<Box<dyn Stream>>,
    pong: tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>,
}

fn io_err(e: std::io::Error) -> PveError {
    if let Some(t) = e.get_ref().and_then(|inner| super::tls_problem(inner)) {
        return t;
    }
    PveError::Unreachable("io".into())
}

/// Opens a WebSocket to `path` (an API path) with `query` on the server of `pve`.
pub async fn connect(pve: &Pve, path: &str, query: &[(&str, &str)]) -> Result<(Reader, Writer), PveError> {
    let mut u = pve.url(path, query);
    let https = u.scheme() == "https";
    if !https && !pve.server().is_plain_http() {
        return Err(PveError::CleartextBlocked(u.host_str().unwrap_or("").into()));
    }
    let headers = pve.ws_headers().await?;
    let host = u.host_str().ok_or(PveError::Unreachable("host".into()))?.trim_matches(|c| c == '[' || c == ']').to_string();
    let port = u.port_or_known_default().unwrap_or(if https { 443 } else { 80 });
    let tcp = tokio::time::timeout(std::time::Duration::from_secs(15), tokio::net::TcpStream::connect((host.as_str(), port)))
        .await
        .map_err(|_| PveError::Unreachable("timeout".into()))?
        .map_err(|_| PveError::Unreachable("connect".into()))?;
    let _ = tcp.set_nodelay(true);
    let mut stream: Box<dyn Stream> = if https {
        let pin = pve.server().cert_pin.clone();
        let cfg = super::tls::client_config(if pin.is_empty() { None } else { Some(pin) });
        let connector = tokio_rustls::TlsConnector::from(Arc::new(cfg));
        let name = rustls::pki_types::ServerName::try_from(host.clone()).map_err(|_| PveError::Unreachable("name".into()))?;
        Box::new(connector.connect(name, tcp).await.map_err(io_err)?)
    } else {
        Box::new(tcp)
    };
    let mut key = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut key);
    let key = base64::engine::general_purpose::STANDARD.encode(key);
    u.set_fragment(None);
    let target = match u.query() {
        Some(q) => format!("{}?{}", u.path(), q),
        None => u.path().to_string(),
    };
    let host_header = match u.port() {
        Some(p) => format!("{}:{p}", u.host_str().unwrap_or("")),
        None => u.host_str().unwrap_or("").to_string(),
    };
    let mut req = format!(
        "GET {target} HTTP/1.1\r\nHost: {host_header}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Protocol: binary\r\nUser-Agent: {}\r\n",
        super::USER_AGENT
    );
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).await.map_err(io_err)?;
    // The answer's head, byte by byte up to the blank line (frames may follow right after).
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        let n = tokio::time::timeout(std::time::Duration::from_secs(20), stream.read(&mut b)).await.map_err(|_| PveError::Unreachable("timeout".into()))?.map_err(io_err)?;
        if n == 0 || head.len() > 16384 {
            return Err(PveError::Unreachable("closed".into()));
        }
        head.push(b[0]);
    }
    let text = String::from_utf8_lossy(&head).to_string();
    let mut lines = text.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let mut parts = status_line.splitn(3, ' ');
    let _ = parts.next();
    let code: u16 = parts.next().and_then(|c| c.parse().ok()).unwrap_or(0);
    let reason = parts.next().map(|r| r.trim().to_string()).filter(|r| !r.is_empty());
    if code != 101 {
        return Err(match code {
            401 => PveError::Unauthorized(reason),
            403 => PveError::Forbidden(reason),
            _ => PveError::Server(code, reason),
        });
    }
    let expected = base64::engine::general_purpose::STANDARD.encode(sha1::Sha1::digest(format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes()));
    let accept = lines.filter_map(|l| l.split_once(':')).find(|(k, _)| k.trim().eq_ignore_ascii_case("sec-websocket-accept")).map(|(_, v)| v.trim().to_string());
    if accept.as_deref() != Some(expected.as_str()) {
        return Err(PveError::NotProxmox(None));
    }
    let (r, w) = tokio::io::split(stream);
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    Ok((Reader { r, pong: tx }, Writer { w, pong: rx }))
}

impl Reader {
    async fn frame(&mut self) -> std::io::Result<(bool, u8, Vec<u8>)> {
        let mut h = [0u8; 2];
        self.r.read_exact(&mut h).await?;
        let fin = h[0] & 0x80 != 0;
        let op = h[0] & 0x0f;
        let masked = h[1] & 0x80 != 0;
        let mut len = (h[1] & 0x7f) as u64;
        if len == 126 {
            let mut b = [0u8; 2];
            self.r.read_exact(&mut b).await?;
            len = u16::from_be_bytes(b) as u64;
        } else if len == 127 {
            let mut b = [0u8; 8];
            self.r.read_exact(&mut b).await?;
            len = u64::from_be_bytes(b);
        }
        if len > 64 * 1024 * 1024 {
            return Err(std::io::Error::other("frame too large"));
        }
        let mut mask = [0u8; 4];
        if masked {
            self.r.read_exact(&mut mask).await?;
        }
        let mut data = vec![0u8; len as usize];
        self.r.read_exact(&mut data).await?;
        if masked {
            for (i, b) in data.iter_mut().enumerate() {
                *b ^= mask[i % 4];
            }
        }
        Ok((fin, op, data))
    }

    /// The next message; Close when the connection ends.
    pub async fn next(&mut self) -> Message {
        let mut buf: Vec<u8> = Vec::new();
        let mut kind = 0u8;
        loop {
            let Ok((fin, op, data)) = self.frame().await else { return Message::Close };
            match op {
                0x0 => buf.extend(data),
                0x1 | 0x2 => {
                    kind = op;
                    buf = data;
                }
                0x8 => return Message::Close,
                0x9 => {
                    let _ = self.pong.send(data);
                    continue;
                }
                _ => continue,
            }
            if fin {
                return if kind == 0x1 { Message::Text(String::from_utf8_lossy(&buf).to_string()) } else { Message::Binary(std::mem::take(&mut buf)) };
            }
        }
    }
}

impl Writer {
    async fn send_frame(&mut self, op: u8, data: &[u8]) -> std::io::Result<()> {
        let mut out = Vec::with_capacity(data.len() + 14);
        out.push(0x80 | op);
        let len = data.len();
        if len < 126 {
            out.push(0x80 | len as u8);
        } else if len < 65536 {
            out.push(0x80 | 126);
            out.extend((len as u16).to_be_bytes());
        } else {
            out.push(0x80 | 127);
            out.extend((len as u64).to_be_bytes());
        }
        let mut mask = [0u8; 4];
        rand::thread_rng().fill_bytes(&mut mask);
        out.extend(mask);
        out.extend(data.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
        self.w.write_all(&out).await?;
        self.w.flush().await
    }

    async fn pongs(&mut self) -> std::io::Result<()> {
        while let Ok(p) = self.pong.try_recv() {
            self.send_frame(0xA, &p).await?;
        }
        Ok(())
    }

    pub async fn binary(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.pongs().await?;
        self.send_frame(0x2, data).await
    }

    pub async fn text(&mut self, data: &str) -> std::io::Result<()> {
        self.pongs().await?;
        self.send_frame(0x1, data.as_bytes()).await
    }

    pub async fn ping(&mut self) -> std::io::Result<()> {
        self.pongs().await?;
        self.send_frame(0x9, b"").await
    }

    pub async fn close(&mut self) {
        let _ = self.send_frame(0x8, &1000u16.to_be_bytes()).await;
        let _ = self.w.shutdown().await;
    }
}

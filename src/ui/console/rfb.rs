// SPDX-License-Identifier: GPL-3.0-only
//! A small RFB (VNC) 3.8 client for VM screens, in place of the Android app's noVNC page. It runs on
//! Tokio over Proxmox's vncwebsocket: version handshake, VNC authentication (DES, with the password from
//! vncproxy) or none, a shared session, 32-bit true colour, and the Raw, CopyRect and Zlib encodings
//! plus the DesktopSize, ExtendedDesktopSize and Cursor pseudo-encodings. The framebuffer is kept as
//! BGRX bytes (GDK's B8G8R8X8) for the screen widget, which is told when a frame is complete.

use std::sync::{Arc, Mutex};

use des::cipher::{BlockEncrypt, KeyInit, generic_array::GenericArray};

use crate::api::ws;

/// What the client sends: input and update requests go through the socket's writer task.
pub type Out = async_channel::Sender<Outgoing>;

pub enum Outgoing {
    Binary(Vec<u8>),
    Text(String),
}

/// The server-drawn pointer shape (Cursor pseudo-encoding): BGRX pixels and a 1-bit mask.
#[derive(Clone)]
pub struct Cursor {
    pub hot_x: usize,
    pub hot_y: usize,
    pub w: usize,
    pub h: usize,
    pub pixels: Vec<u8>,
    pub mask: Vec<u8>,
}

impl Cursor {
    pub fn visible_at(&self, x: usize, y: usize) -> bool {
        let row = self.w.div_ceil(8);
        self.mask.get(y * row + x / 8).is_some_and(|b| b & (0x80 >> (x % 8)) != 0)
    }
}

/// The remote screen.
#[derive(Default)]
pub struct Framebuffer {
    pub w: usize,
    pub h: usize,
    /// BGRX, 4 bytes a pixel, `w * 4` per row.
    pub data: Vec<u8>,
    /// Changed since the screen last drew: (x, y, w, h).
    pub dirty: Option<(usize, usize, usize, usize)>,
    pub resized: bool,
    pub cursor: Option<Cursor>,
    pub cursor_changed: bool,
}

impl Framebuffer {
    fn resize(&mut self, w: usize, h: usize) {
        self.w = w;
        self.h = h;
        self.data = vec![0; w * h * 4];
        self.resized = true;
        self.dirty = Some((0, 0, w, h));
    }

    fn mark(&mut self, x: usize, y: usize, w: usize, h: usize) {
        self.dirty = Some(match self.dirty {
            None => (x, y, w, h),
            Some((dx, dy, dw, dh)) => {
                let (x0, y0) = (dx.min(x), dy.min(y));
                let (x1, y1) = ((dx + dw).max(x + w), (dy + dh).max(y + h));
                (x0, y0, x1 - x0, y1 - y0)
            }
        });
    }

    /// Copies `pixels` (BGRX rows of `w`) into the rectangle, clipped to the screen.
    fn put(&mut self, x: usize, y: usize, w: usize, h: usize, pixels: &[u8]) {
        for row in 0..h {
            let yy = y + row;
            if yy >= self.h || x >= self.w {
                break;
            }
            let n = w.min(self.w - x);
            let src = &pixels[row * w * 4..row * w * 4 + n * 4];
            let dst = (yy * self.w + x) * 4;
            self.data[dst..dst + n * 4].copy_from_slice(src);
        }
        self.mark(x, y, w, h);
    }

    fn copy_rect(&mut self, x: usize, y: usize, w: usize, h: usize, sx: usize, sy: usize) {
        if x + w > self.w || y + h > self.h || sx + w > self.w || sy + h > self.h {
            return;
        }
        let rows: Vec<Vec<u8>> = (0..h).map(|r| self.data[((sy + r) * self.w + sx) * 4..((sy + r) * self.w + sx + w) * 4].to_vec()).collect();
        for (r, line) in rows.iter().enumerate() {
            let d = ((y + r) * self.w + x) * 4;
            self.data[d..d + w * 4].copy_from_slice(line);
        }
        self.mark(x, y, w, h);
    }
}

/// Events for the screen widget.
pub enum Event {
    /// Connected (the handshake is done).
    Connected,
    /// A complete update is in the framebuffer.
    Frame,
    /// The server or the network ended the session.
    Closed,
    /// A protocol or authentication problem, with the server's reason.
    Failed(String),
}

/// The bytes of a stream of WebSocket messages.
struct Input {
    r: ws::Reader,
    buf: Vec<u8>,
    pos: usize,
}

impl Input {
    async fn fill(&mut self, n: usize) -> Result<(), ()> {
        while self.buf.len() - self.pos < n {
            if self.pos > 0 && self.pos == self.buf.len() {
                self.buf.clear();
                self.pos = 0;
            }
            match self.r.next().await {
                ws::Message::Binary(b) => self.buf.extend(b),
                ws::Message::Text(t) => self.buf.extend(t.into_bytes()),
                ws::Message::Close => return Err(()),
            }
        }
        Ok(())
    }
    async fn bytes(&mut self, n: usize) -> Result<Vec<u8>, ()> {
        self.fill(n).await?;
        let v = self.buf[self.pos..self.pos + n].to_vec();
        self.pos += n;
        if self.pos == self.buf.len() {
            self.buf.clear();
            self.pos = 0;
        }
        Ok(v)
    }
    async fn u8(&mut self) -> Result<u8, ()> {
        Ok(self.bytes(1).await?[0])
    }
    async fn u16(&mut self) -> Result<u16, ()> {
        let b = self.bytes(2).await?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }
    async fn u32(&mut self) -> Result<u32, ()> {
        let b = self.bytes(4).await?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }
    async fn skip(&mut self, n: usize) -> Result<(), ()> {
        self.bytes(n).await.map(|_| ())
    }
}

/// The VNC authentication answer: the 16-byte challenge DES-encrypted with the password's first 8
/// bytes as key, each byte's bits reversed (how VNC has always done it).
pub fn vnc_auth_response(password: &str, challenge: &[u8; 16]) -> [u8; 16] {
    let mut key = [0u8; 8];
    for (i, b) in password.as_bytes().iter().take(8).enumerate() {
        key[i] = b.reverse_bits();
    }
    let cipher = des::Des::new(GenericArray::from_slice(&key));
    let mut out = *challenge;
    for chunk in out.chunks_mut(8) {
        cipher.encrypt_block(GenericArray::from_mut_slice(chunk));
    }
    out
}

pub const ENC_RAW: i32 = 0;
pub const ENC_COPYRECT: i32 = 1;
pub const ENC_ZLIB: i32 = 6;
pub const ENC_CURSOR: i32 = -239;
pub const ENC_DESKTOP_SIZE: i32 = -223;
pub const ENC_EXT_DESKTOP_SIZE: i32 = -308;

/// ClientInit, SetPixelFormat (32 bpp little-endian true colour, BGRX in memory) and SetEncodings.
fn setup_messages() -> Vec<u8> {
    let mut m = vec![0u8, 0, 0, 0];
    // bpp, depth, big-endian, true-colour, r/g/b max, r/g/b shift, padding
    m.extend([32u8, 24, 0, 1]);
    m.extend(255u16.to_be_bytes());
    m.extend(255u16.to_be_bytes());
    m.extend(255u16.to_be_bytes());
    m.extend([16u8, 8, 0, 0, 0, 0]);
    let encodings = [ENC_ZLIB, ENC_COPYRECT, ENC_RAW, ENC_CURSOR, ENC_EXT_DESKTOP_SIZE, ENC_DESKTOP_SIZE];
    m.extend([2u8, 0]);
    m.extend((encodings.len() as u16).to_be_bytes());
    for e in encodings {
        m.extend(e.to_be_bytes());
    }
    m
}

pub fn update_request(incremental: bool, w: usize, h: usize) -> Vec<u8> {
    let mut m = vec![3u8, incremental as u8, 0, 0, 0, 0];
    m.extend((w.min(65535) as u16).to_be_bytes());
    m.extend((h.min(65535) as u16).to_be_bytes());
    m
}

pub fn key_event(down: bool, keysym: u32) -> Vec<u8> {
    let mut m = vec![4u8, down as u8, 0, 0];
    m.extend(keysym.to_be_bytes());
    m
}

pub fn pointer_event(buttons: u8, x: usize, y: usize) -> Vec<u8> {
    let mut m = vec![5u8, buttons];
    m.extend((x.min(65535) as u16).to_be_bytes());
    m.extend((y.min(65535) as u16).to_be_bytes());
    m
}

/// An X11 keysym for a typed character.
pub fn keysym_for_char(c: char) -> u32 {
    match c {
        '\n' | '\r' => 0xff0d,
        '\t' => 0xff09,
        '\u{8}' => 0xff08,
        '\u{1b}' => 0xff1b,
        c if (' '..='~').contains(&c) || ('\u{a0}'..='\u{ff}').contains(&c) => c as u32,
        c => 0x0100_0000 | c as u32,
    }
}

/// Runs the session until it ends: handshake, then server messages into `fb`. Events go to `events`.
pub async fn run(r: ws::Reader, out: Out, password: String, fb: Arc<Mutex<Framebuffer>>, events: async_channel::Sender<Event>) {
    let mut inp = Input { r, buf: vec![], pos: 0 };
    let result = session(&mut inp, &out, &password, &fb, &events).await;
    let _ = events
        .send(match result {
            Ok(()) | Err(None) => Event::Closed,
            Err(Some(reason)) => Event::Failed(reason),
        })
        .await;
}

type Fail = Option<String>;

async fn reason(inp: &mut Input) -> String {
    match inp.u32().await {
        Ok(n) if n < 4096 => inp.bytes(n as usize).await.map(|b| String::from_utf8_lossy(&b).to_string()).unwrap_or_default(),
        _ => String::new(),
    }
}

async fn send(out: &Out, m: Vec<u8>) -> Result<(), Fail> {
    out.send(Outgoing::Binary(m)).await.map_err(|_| None)
}

async fn session(inp: &mut Input, out: &Out, password: &str, fb: &Arc<Mutex<Framebuffer>>, events: &async_channel::Sender<Event>) -> Result<(), Fail> {
    let version = inp.bytes(12).await.map_err(|_| None)?;
    let v = String::from_utf8_lossy(&version).to_string();
    if !v.starts_with("RFB ") {
        return Err(Some("not a VNC server".into()));
    }
    let minor: u32 = v.get(8..11).and_then(|m| m.parse().ok()).unwrap_or(3);
    let minor = if minor >= 8 { 8 } else if minor >= 7 { 7 } else { 3 };
    send(out, format!("RFB 003.00{minor}\n").into_bytes()).await?;
    let chosen = if minor == 3 {
        let t = inp.u32().await.map_err(|_| None)?;
        if t == 0 {
            return Err(Some(reason(inp).await));
        }
        t as u8
    } else {
        let n = inp.u8().await.map_err(|_| None)?;
        if n == 0 {
            return Err(Some(reason(inp).await));
        }
        let types = inp.bytes(n as usize).await.map_err(|_| None)?;
        let pick = if types.contains(&2) {
            2
        } else if types.contains(&1) {
            1
        } else {
            return Err(Some("no supported security type".into()));
        };
        send(out, vec![pick]).await?;
        pick
    };
    match chosen {
        2 => {
            let c = inp.bytes(16).await.map_err(|_| None)?;
            let mut challenge = [0u8; 16];
            challenge.copy_from_slice(&c);
            send(out, vnc_auth_response(password, &challenge).to_vec()).await?;
        }
        1 => {}
        _ => return Err(Some("no supported security type".into())),
    }
    if chosen == 2 || minor == 8 {
        let res = inp.u32().await.map_err(|_| None)?;
        if res != 0 {
            let why = if minor == 8 { reason(inp).await } else { String::new() };
            return Err(Some(if why.is_empty() { "authentication failed".into() } else { why }));
        }
    }
    // ClientInit (shared), then the server's ServerInit.
    send(out, vec![1]).await?;
    let w = inp.u16().await.map_err(|_| None)? as usize;
    let h = inp.u16().await.map_err(|_| None)? as usize;
    inp.skip(16).await.map_err(|_| None)?;
    let name = reason(inp).await;
    fb.lock().map_err(|_| None)?.resize(w, h);
    send(out, setup_messages()).await?;
    send(out, update_request(false, w, h)).await?;
    let _ = name;
    let _ = events.send(Event::Connected).await;
    let mut zlib = flate2::Decompress::new(true);
    loop {
        let kind = inp.u8().await.map_err(|_| None)?;
        match kind {
            0 => {
                inp.skip(1).await.map_err(|_| None)?;
                let n = inp.u16().await.map_err(|_| None)?;
                for _ in 0..n {
                    let x = inp.u16().await.map_err(|_| None)? as usize;
                    let y = inp.u16().await.map_err(|_| None)? as usize;
                    let rw = inp.u16().await.map_err(|_| None)? as usize;
                    let rh = inp.u16().await.map_err(|_| None)? as usize;
                    let enc = inp.u32().await.map_err(|_| None)? as i32;
                    match enc {
                        ENC_RAW => {
                            let px = inp.bytes(rw * rh * 4).await.map_err(|_| None)?;
                            fb.lock().map_err(|_| None)?.put(x, y, rw, rh, &px);
                        }
                        ENC_COPYRECT => {
                            let sx = inp.u16().await.map_err(|_| None)? as usize;
                            let sy = inp.u16().await.map_err(|_| None)? as usize;
                            fb.lock().map_err(|_| None)?.copy_rect(x, y, rw, rh, sx, sy);
                        }
                        ENC_ZLIB => {
                            let len = inp.u32().await.map_err(|_| None)? as usize;
                            let data = inp.bytes(len).await.map_err(|_| None)?;
                            let mut px = vec![0u8; rw * rh * 4];
                            inflate(&mut zlib, &data, &mut px).map_err(|e| Some(e.to_string()))?;
                            fb.lock().map_err(|_| None)?.put(x, y, rw, rh, &px);
                        }
                        ENC_CURSOR => {
                            let px = inp.bytes(rw * rh * 4).await.map_err(|_| None)?;
                            let mask = inp.bytes(rw.div_ceil(8) * rh).await.map_err(|_| None)?;
                            let mut f = fb.lock().map_err(|_| None)?;
                            f.cursor = if rw == 0 || rh == 0 { None } else { Some(Cursor { hot_x: x, hot_y: y, w: rw, h: rh, pixels: px, mask }) };
                            f.cursor_changed = true;
                        }
                        ENC_DESKTOP_SIZE => fb.lock().map_err(|_| None)?.resize(rw, rh),
                        ENC_EXT_DESKTOP_SIZE => {
                            let screens = inp.u8().await.map_err(|_| None)? as usize;
                            inp.skip(3 + screens * 16).await.map_err(|_| None)?;
                            // x is the reason, y the status: only a successful change resizes.
                            if y == 0 {
                                fb.lock().map_err(|_| None)?.resize(rw, rh);
                            }
                        }
                        other => return Err(Some(format!("unsupported encoding {other}"))),
                    }
                }
                let (w, h) = {
                    let f = fb.lock().map_err(|_| None)?;
                    (f.w, f.h)
                };
                let _ = events.send(Event::Frame).await;
                send(out, update_request(true, w, h)).await?;
            }
            1 => {
                inp.skip(3).await.map_err(|_| None)?;
                let n = inp.u16().await.map_err(|_| None)? as usize;
                inp.skip(n * 6).await.map_err(|_| None)?;
            }
            2 => {}
            3 => {
                inp.skip(3).await.map_err(|_| None)?;
                let _ = reason(inp).await;
            }
            other => return Err(Some(format!("unknown message {other}"))),
        }
    }
}

fn inflate(z: &mut flate2::Decompress, data: &[u8], out: &mut [u8]) -> Result<(), flate2::DecompressError> {
    let (mut used_in, mut filled) = (0usize, 0usize);
    loop {
        let (bi, bo) = (z.total_in(), z.total_out());
        z.decompress(&data[used_in..], &mut out[filled..], flate2::FlushDecompress::Sync)?;
        used_in += (z.total_in() - bi) as usize;
        filled += (z.total_out() - bo) as usize;
        if filled >= out.len() || (used_in >= data.len() && z.total_out() == bo) {
            return Ok(());
        }
        if z.total_in() == bi && z.total_out() == bo {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn des_known_answer() {
        // Classic VNC test vector: password "password", challenge 0..15.
        let challenge: [u8; 16] = core::array::from_fn(|i| i as u8);
        let r = vnc_auth_response("password", &challenge);
        // Self-consistency: decrypting with the same reversed key gives the challenge back.
        use des::cipher::BlockDecrypt;
        let key: Vec<u8> = b"password".iter().map(|b| b.reverse_bits()).collect();
        let c = des::Des::new(GenericArray::from_slice(&key));
        let mut back = r;
        for chunk in back.chunks_mut(8) {
            c.decrypt_block(GenericArray::from_mut_slice(chunk));
        }
        assert_eq!(back, challenge);
        assert_ne!(r, challenge);
    }

    #[test]
    fn des_standard_vector() {
        // The textbook DES example: key 133457799BBCDFF1, 0123456789ABCDEF → 85E813540F0AB405.
        let key = [0x13u8, 0x34, 0x57, 0x79, 0x9B, 0xBC, 0xDF, 0xF1];
        let c = des::Des::new(GenericArray::from_slice(&key));
        let mut blk = [0x01u8, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF];
        c.encrypt_block(GenericArray::from_mut_slice(&mut blk));
        assert_eq!(blk, [0x85, 0xE8, 0x13, 0x54, 0x0F, 0x0A, 0xB4, 0x05]);
        // VNC: the password's first 8 bytes, bits reversed, are the key.
        let ascii_key: Vec<u8> = b"Pa55w0rd".iter().map(|b| b.reverse_bits()).collect();
        let c = des::Des::new(GenericArray::from_slice(&ascii_key));
        let challenge: [u8; 16] = core::array::from_fn(|i| (i * 7) as u8);
        let mut want = challenge;
        for ch in want.chunks_mut(8) {
            c.encrypt_block(GenericArray::from_mut_slice(ch));
        }
        assert_eq!(vnc_auth_response("Pa55w0rd-longer", &challenge), want);
    }

    #[test]
    fn copyrect_and_put() {
        let mut f = Framebuffer::default();
        f.resize(4, 4);
        f.put(0, 0, 1, 1, &[1, 2, 3, 0]);
        f.copy_rect(3, 3, 1, 1, 0, 0);
        assert_eq!(&f.data[(3 * 4 + 3) * 4..(3 * 4 + 3) * 4 + 4], &[1, 2, 3, 0]);
        assert_eq!(f.dirty, Some((0, 0, 4, 4)));
    }

    #[test]
    fn zlib_rect() {
        use std::io::Write;
        let px: Vec<u8> = (0..64u8).collect();
        let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(&px).unwrap();
        let data = e.finish().unwrap();
        let mut z = flate2::Decompress::new(true);
        let mut out = vec![0u8; 64];
        inflate(&mut z, &data, &mut out).unwrap();
        assert_eq!(out, px);
    }

    #[test]
    fn keysyms() {
        assert_eq!(keysym_for_char('a'), 0x61);
        assert_eq!(keysym_for_char('é'), 0xe9);
        assert_eq!(keysym_for_char('€'), 0x0100_20ac);
        assert_eq!(keysym_for_char('\n'), 0xff0d);
    }
}

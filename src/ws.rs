//! Minimal, zero-dependency RFC 6455 WebSocket client over local `TcpStream`.

use crate::Result;
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const MAX_MESSAGE_BYTES: usize = 32 * 1024 * 1024;
const FRAME_IO_TIMEOUT: Duration = Duration::from_secs(5);

static PRNG_COUNTER: AtomicU64 = AtomicU64::new(0x9E37_79B9_7F4A_7C15);

#[derive(Debug, PartialEq, Eq)]
pub enum WsEvent {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close,
    Timeout,
}

pub struct WsClient {
    stream: TcpStream,
    leftover: Vec<u8>,
    leftover_pos: usize,
    idle_read_timeout: Duration,
    current_timeout: Option<Duration>,
}

fn next_u64() -> u64 {
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;
    let c = PRNG_COUNTER.fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed);
    let mut x = t ^ c ^ ((std::process::id() as u64).rotate_left(17));
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    x.wrapping_mul(0x2545_F491_4F6C_DD1D)
}

fn random_mask() -> [u8; 4] {
    (next_u64() as u32).to_be_bytes()
}

/// Pure-Rust SHA-1 (RFC 3174) for RFC 6455 `Sec-WebSocket-Accept` verification.
pub fn sha1(input: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;

    let bit_len = (input.len() as u64) * 8;
    let mut msg = Vec::with_capacity((input.len() + 9).div_ceil(64) * 64);
    msg.extend_from_slice(input);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }

        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

pub fn compute_accept_key(sec_ws_key: &str) -> String {
    let mut buf = String::with_capacity(sec_ws_key.len() + WS_GUID.len());
    buf.push_str(sec_ws_key.trim());
    buf.push_str(WS_GUID);
    BASE64.encode(sha1(buf.as_bytes()))
}

fn parse_ws_url(ws_url: &str) -> Result<(String, String)> {
    let rest = ws_url
        .strip_prefix("ws://")
        .ok_or_else(|| format!("Only local ws:// URLs are supported, got: {ws_url}"))?;
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    if authority.is_empty() {
        return Err(format!("Missing host in WebSocket URL: {ws_url}").into());
    }
    let host_port = if authority.contains(':') {
        authority.to_string()
    } else {
        format!("{authority}:80")
    };
    Ok((host_port, path.to_string()))
}

impl WsClient {
    pub fn connect(ws_url: &str, idle_read_timeout: Duration) -> Result<Self> {
        let (host_port, path) = parse_ws_url(ws_url)?;
        let mut stream = if let Ok(addr) = host_port.parse::<SocketAddr>() {
            TcpStream::connect_timeout(&addr, Duration::from_secs(3))?
        } else {
            TcpStream::connect(&host_port)?
        };
        stream.set_read_timeout(Some(FRAME_IO_TIMEOUT))?;
        stream.set_write_timeout(Some(FRAME_IO_TIMEOUT))?;
        let _ = stream.set_nodelay(true);

        let mut key_bytes = [0u8; 16];
        key_bytes[0..8].copy_from_slice(&next_u64().to_be_bytes());
        key_bytes[8..16].copy_from_slice(&next_u64().to_be_bytes());
        let ws_key = BASE64.encode(key_bytes);
        let expected_accept = compute_accept_key(&ws_key);

        let handshake = format!(
            "GET {path} HTTP/1.1\r\nHost: {host_port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {ws_key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        stream.write_all(handshake.as_bytes())?;

        let mut resp_buf = Vec::with_capacity(512);
        let mut tmp = [0u8; 512];
        let header_end = loop {
            let n = stream.read(&mut tmp)?;
            if n == 0 {
                return Err("WebSocket handshake closed before response headers".into());
            }
            resp_buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = resp_buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos;
            }
            if resp_buf.len() > 16 * 1024 {
                return Err("WebSocket handshake response header too large".into());
            }
        };

        let header_str = String::from_utf8_lossy(&resp_buf[..header_end]);
        let status = header_str.lines().next().unwrap_or("");
        if !status.contains(" 101") {
            return Err(format!("WebSocket handshake rejected: {status}").into());
        }

        let accept_ok = header_str.lines().any(|line| {
            if let Some((k, v)) = line.split_once(':') {
                k.trim().eq_ignore_ascii_case("sec-websocket-accept")
                    && v.trim() == expected_accept
            } else {
                false
            }
        });
        if !accept_ok {
            return Err("WebSocket handshake Sec-WebSocket-Accept mismatch".into());
        }

        let leftover = resp_buf[header_end + 4..].to_vec();
        Ok(Self {
            stream,
            leftover,
            leftover_pos: 0,
            idle_read_timeout,
            current_timeout: Some(FRAME_IO_TIMEOUT),
        })
    }

    pub fn send_text(&mut self, text: &str) -> Result<()> {
        self.write_frame(0x01, text.as_bytes())
    }

    pub fn send_pong(&mut self, payload: &[u8]) -> Result<()> {
        self.write_frame(0x0A, payload)
    }

    pub fn close(&mut self) {
        let _ = self.write_frame(0x08, &[]);
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }

    /// Writes a masked RFC 6455 client frame using a fixed 8 KiB stack buffer.
    fn write_frame(&mut self, opcode: u8, payload: &[u8]) -> Result<()> {
        let mask = random_mask();
        let mut header = [0u8; 14];
        header[0] = 0x80 | (opcode & 0x0F);
        let len = payload.len();
        let hdr_len = if len <= 125 {
            header[1] = 0x80 | (len as u8);
            header[2..6].copy_from_slice(&mask);
            6
        } else if len <= 65_535 {
            header[1] = 0x80 | 126;
            header[2..4].copy_from_slice(&(len as u16).to_be_bytes());
            header[4..8].copy_from_slice(&mask);
            8
        } else {
            header[1] = 0x80 | 127;
            header[2..10].copy_from_slice(&(len as u64).to_be_bytes());
            header[10..14].copy_from_slice(&mask);
            14
        };

        self.stream.write_all(&header[..hdr_len])?;

        let mut scratch = [0u8; 8192];
        let mut offset = 0usize;
        while offset < len {
            let chunk_len = (len - offset).min(scratch.len());
            for i in 0..chunk_len {
                scratch[i] = payload[offset + i] ^ mask[(offset + i) & 3];
            }
            self.stream.write_all(&scratch[..chunk_len])?;
            offset += chunk_len;
        }
        Ok(())
    }

    fn set_read_timeout_if_changed(&mut self, dur: Duration) -> io::Result<()> {
        if self.current_timeout != Some(dur) {
            self.stream.set_read_timeout(Some(dur))?;
            self.current_timeout = Some(dur);
        }
        Ok(())
    }

    fn read_first_byte_with_idle_timeout(&mut self) -> io::Result<Option<u8>> {
        if self.leftover_pos < self.leftover.len() {
            let b = self.leftover[self.leftover_pos];
            self.leftover_pos += 1;
            if self.leftover_pos >= self.leftover.len() {
                self.leftover.clear();
                self.leftover_pos = 0;
            }
            return Ok(Some(b));
        }

        self.set_read_timeout_if_changed(self.idle_read_timeout)?;
        let mut tmp = [0u8; 4096];
        match self.stream.read(&mut tmp) {
            Ok(0) => Err(io::Error::new(io::ErrorKind::UnexpectedEof, "WS EOF")),
            Ok(n) => {
                if n > 1 {
                    self.leftover.clear();
                    self.leftover.extend_from_slice(&tmp[1..n]);
                    self.leftover_pos = 0;
                }
                Ok(Some(tmp[0]))
            }
            Err(ref e)
                if e.kind() == io::ErrorKind::WouldBlock
                    || e.kind() == io::ErrorKind::TimedOut =>
            {
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    fn read_exact_frame(&mut self, buf: &mut [u8]) -> io::Result<()> {
        let mut filled = 0;
        if self.leftover_pos < self.leftover.len() {
            let avail = self.leftover.len() - self.leftover_pos;
            let take = avail.min(buf.len());
            buf[..take].copy_from_slice(&self.leftover[self.leftover_pos..self.leftover_pos + take]);
            self.leftover_pos += take;
            if self.leftover_pos >= self.leftover.len() {
                self.leftover.clear();
                self.leftover_pos = 0;
            }
            filled = take;
        }
        if filled < buf.len() {
            self.set_read_timeout_if_changed(FRAME_IO_TIMEOUT)?;
            self.stream.read_exact(&mut buf[filled..])?;
        }
        Ok(())
    }

    pub fn read_event(&mut self) -> Result<WsEvent> {
        let mut fragmented_opcode: Option<u8> = None;
        let mut assembled: Vec<u8> = Vec::new();

        loop {
            let b0 = if fragmented_opcode.is_none() {
                match self.read_first_byte_with_idle_timeout()? {
                    Some(b) => b,
                    None => return Ok(WsEvent::Timeout),
                }
            } else {
                let mut b = [0u8; 1];
                self.read_exact_frame(&mut b)?;
                b[0]
            };

            let mut b1_arr = [0u8; 1];
            self.read_exact_frame(&mut b1_arr)?;
            let b1 = b1_arr[0];

            let fin = (b0 & 0x80) != 0;
            let opcode = b0 & 0x0F;
            let masked = (b1 & 0x80) != 0;
            let len7 = (b1 & 0x7F) as u64;

            let payload_len: usize = match len7 {
                0..=125 => len7 as usize,
                126 => {
                    let mut ext = [0u8; 2];
                    self.read_exact_frame(&mut ext)?;
                    u16::from_be_bytes(ext) as usize
                }
                127 => {
                    let mut ext = [0u8; 8];
                    self.read_exact_frame(&mut ext)?;
                    let raw = u64::from_be_bytes(ext);
                    if raw > MAX_MESSAGE_BYTES as u64 {
                        return Err(format!("WebSocket frame exceeds limit: {raw} bytes").into());
                    }
                    raw as usize
                }
                _ => unreachable!(),
            };

            if assembled.len().saturating_add(payload_len) > MAX_MESSAGE_BYTES {
                return Err("WebSocket message exceeds 32 MiB limit".into());
            }

            let mask_key = if masked {
                let mut m = [0u8; 4];
                self.read_exact_frame(&mut m)?;
                Some(m)
            } else {
                None
            };

            let mut payload = vec![0u8; payload_len];
            if payload_len > 0 {
                self.read_exact_frame(&mut payload)?;
                if let Some(m) = mask_key {
                    for (i, byte) in payload.iter_mut().enumerate() {
                        *byte ^= m[i & 3];
                    }
                }
            }

            match opcode {
                0x08 => return Ok(WsEvent::Close),
                0x09 => {
                    if fragmented_opcode.is_none() {
                        return Ok(WsEvent::Ping(payload));
                    }
                    let _ = self.send_pong(&payload);
                    continue;
                }
                0x0A => {
                    if fragmented_opcode.is_none() {
                        return Ok(WsEvent::Pong(payload));
                    }
                    continue;
                }
                0x01 | 0x02 => {
                    if fin {
                        return if opcode == 0x01 {
                            Ok(WsEvent::Text(String::from_utf8(payload)?))
                        } else {
                            Ok(WsEvent::Binary(payload))
                        };
                    }
                    fragmented_opcode = Some(opcode);
                    assembled = payload;
                }
                0x00 => {
                    assembled.extend_from_slice(&payload);
                    if fin {
                        let op = fragmented_opcode.unwrap_or(0x01);
                        return if op == 0x01 {
                            Ok(WsEvent::Text(String::from_utf8(assembled)?))
                        } else {
                            Ok(WsEvent::Binary(assembled))
                        };
                    }
                }
                other => return Err(format!("Unsupported WebSocket opcode: 0x{other:x}").into()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    fn write_server_frame(stream: &mut TcpStream, fin: bool, opcode: u8, payload: &[u8]) {
        let mut hdr = Vec::with_capacity(10);
        hdr.push((if fin { 0x80 } else { 0x00 }) | (opcode & 0x0F));
        if payload.len() <= 125 {
            hdr.push(payload.len() as u8);
        } else {
            hdr.push(126);
            hdr.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        }
        stream.write_all(&hdr).unwrap();
        stream.write_all(payload).unwrap();
    }

    fn read_client_frame(stream: &mut TcpStream) -> (u8, Vec<u8>) {
        let mut h = [0u8; 2];
        stream.read_exact(&mut h).unwrap();
        let opcode = h[0] & 0x0F;
        let len = (h[1] & 0x7F) as usize;
        let mut mask = [0u8; 4];
        stream.read_exact(&mut mask).unwrap();
        let mut data = vec![0u8; len];
        stream.read_exact(&mut data).unwrap();
        for (i, b) in data.iter_mut().enumerate() {
            *b ^= mask[i & 3];
        }
        (opcode, data)
    }

    #[test]
    fn rfc6455_accept_key_vector() {
        assert_eq!(
            compute_accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn loopback_handshake_fragment_and_ping_pong() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let srv = thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut buf = [0u8; 1024];
            let n = sock.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..n]);
            let key = req
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    if k.trim().eq_ignore_ascii_case("sec-websocket-key") {
                        Some(v.trim().to_string())
                    } else {
                        None
                    }
                })
                .unwrap();
            let accept = compute_accept_key(&key);
            let resp = format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
            );
            sock.write_all(resp.as_bytes()).unwrap();

            let (op, msg) = read_client_frame(&mut sock);
            assert_eq!(op, 0x01);
            assert_eq!(msg, b"hello-rust");

            // Send fragmented text with interleaved ping in between
            write_server_frame(&mut sock, false, 0x01, b"part1-");
            write_server_frame(&mut sock, true, 0x09, b"hb");
            write_server_frame(&mut sock, true, 0x00, b"part2");

            let (pong_op, pong_data) = read_client_frame(&mut sock);
            assert_eq!(pong_op, 0x0A);
            assert_eq!(pong_data, b"hb");

            let (close_op, _) = read_client_frame(&mut sock);
            assert_eq!(close_op, 0x08);
        });

        let mut client =
            WsClient::connect(&format!("ws://127.0.0.1:{port}/devtools/page/1"), Duration::from_secs(2))
                .unwrap();
        client.send_text("hello-rust").unwrap();
        assert_eq!(
            client.read_event().unwrap(),
            WsEvent::Text("part1-part2".into())
        );
        client.close();
        srv.join().unwrap();
    }

    fn encode_server_frame(fin: bool, opcode: u8, payload: &[u8]) -> Vec<u8> {
        let mut frame = Vec::with_capacity(10 + payload.len());
        frame.push((if fin { 0x80 } else { 0x00 }) | (opcode & 0x0F));
        if payload.len() <= 125 {
            frame.push(payload.len() as u8);
        } else {
            frame.push(126);
            frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        }
        frame.extend_from_slice(payload);
        frame
    }

    #[test]
    fn pipelined_frames_and_split_frame_timeout_tracking() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let idle_timeout = Duration::from_millis(120);

        let srv = thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let _ = sock.set_nodelay(true);
            let mut buf = [0u8; 1024];
            let n = sock.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..n]);
            let key = req
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    if k.trim().eq_ignore_ascii_case("sec-websocket-key") {
                        Some(v.trim().to_string())
                    } else {
                        None
                    }
                })
                .unwrap();
            let accept = compute_accept_key(&key);
            let resp = format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
            );
            sock.write_all(resp.as_bytes()).unwrap();

            // Wait for client ack so handshake and pipelined frames do not coalesce in connect()
            let (op_b, ack_b) = read_client_frame(&mut sock);
            assert_eq!(op_b, 0x01);
            assert_eq!(ack_b, b"ready-batch");

            // Send 3 frames back-to-back in a single TCP write
            let mut batch = Vec::new();
            batch.extend_from_slice(&encode_server_frame(true, 0x01, b"frame-one"));
            batch.extend_from_slice(&encode_server_frame(
                true,
                0x01,
                b"frame-two-with-more-bytes",
            ));
            batch.extend_from_slice(&encode_server_frame(true, 0x01, b"frame-three"));
            sock.write_all(&batch).unwrap();

            // Wait for client ack before sending split frame
            let (op, ack) = read_client_frame(&mut sock);
            assert_eq!(op, 0x01);
            assert_eq!(ack, b"ready-split");

            // Send split frame: header first, 40ms pause, then payload
            let split_payload = b"split-payload-ok";
            let split_hdr = [0x81u8, split_payload.len() as u8];
            sock.write_all(&split_hdr).unwrap();
            thread::sleep(Duration::from_millis(40));
            sock.write_all(split_payload).unwrap();

            // Keep connection alive until client sends Close so idle timeout test triggers cleanly
            let (close_op, _) = read_client_frame(&mut sock);
            assert_eq!(close_op, 0x08);
        });

        let mut client = WsClient::connect(
            &format!("ws://127.0.0.1:{port}/devtools/page/2"),
            idle_timeout,
        )
        .unwrap();
        assert_eq!(client.current_timeout, Some(FRAME_IO_TIMEOUT));

        // Request 3 pipelined frames: read_first_byte_with_idle_timeout reads all 3 in one 4096-byte read
        client.send_text("ready-batch").unwrap();
        assert_eq!(client.read_event().unwrap(), WsEvent::Text("frame-one".into()));
        assert_eq!(client.current_timeout, Some(idle_timeout));
        assert_eq!(
            client.read_event().unwrap(),
            WsEvent::Text("frame-two-with-more-bytes".into())
        );
        assert_eq!(
            client.read_event().unwrap(),
            WsEvent::Text("frame-three".into())
        );
        assert!(client.leftover.is_empty());
        assert_eq!(client.leftover_pos, 0);
        assert_eq!(client.current_timeout, Some(idle_timeout));

        // Request split frame: header read under idle_timeout, payload triggers FRAME_IO_TIMEOUT
        client.send_text("ready-split").unwrap();
        assert_eq!(
            client.read_event().unwrap(),
            WsEvent::Text("split-payload-ok".into())
        );
        assert_eq!(client.current_timeout, Some(FRAME_IO_TIMEOUT));

        // Subsequent idle read transitions back to idle_timeout and returns Timeout
        assert_eq!(client.read_event().unwrap(), WsEvent::Timeout);
        assert_eq!(client.current_timeout, Some(idle_timeout));

        client.close();
        srv.join().unwrap();
    }
}

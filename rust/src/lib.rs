use std::io::Cursor;
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

#[cfg(windows)]
pub mod native_h264;

pub const MTU: usize = 1400;
pub const HDR: usize = 13;

pub const T_PUNCH: u8 = 1;
pub const T_FRAME: u8 = 2;
pub const T_INPUT: u8 = 3;
pub const T_CTRL: u8 = 4;
pub const T_H264: u8 = 5;
pub const T_FRAME_ROI: u8 = 6;  // 与 T_H264 解耦

#[derive(Debug, Clone)]
pub enum Event {
    Frame(Vec<u8>),
    H264(Vec<u8>),
    Roi(Vec<u8>),
    Input(String),
    Ctrl(String),
    Peer(SocketAddr),
}

pub fn local_endpoint(port: u16) -> std::io::Result<(String, u16, UdpSocket)> {
    let probe = UdpSocket::bind("0.0.0.0:0")?;
    probe.connect("223.5.5.5:80")?;
    let ip = probe.local_addr()?.ip().to_string();
    drop(probe);
    let sock = UdpSocket::bind(("0.0.0.0", port))?;
    sock.set_read_timeout(Some(Duration::from_millis(400)))?;
    let p = sock.local_addr()?.port();
    Ok((ip, p, sock))
}

pub struct Node {
    pub ip: String,
    pub port: u16,
    sock: Arc<UdpSocket>,
    peer: Arc<Mutex<Option<SocketAddr>>>,
    peers: Arc<Mutex<Vec<SocketAddr>>>,
    frame_id: Arc<AtomicU32>,
    pub tx: tokio::sync::broadcast::Sender<Event>,
}

impl Node {
    pub fn new() -> anyhow::Result<Node> {
        let (ip, port, sock) = local_endpoint(0)?;
        let sock = Arc::new(sock);
        let peer = Arc::new(Mutex::new(None));
        let peers = Arc::new(Mutex::new(Vec::new()));
        let frame_id = Arc::new(AtomicU32::new(0));
        let (tx, _rx) = tokio::sync::broadcast::channel(64);

        let s2 = sock.clone();
        let p2 = peer.clone();
        let ps2 = peers.clone();
        let tx2 = tx.clone();
        thread::spawn(move || {
            let mut buf = [0u8; 4096];
            let mut slots: std::collections::HashMap<u32, std::collections::HashMap<u32, Vec<u8>>> =
                std::collections::HashMap::new();
            loop {
                let (n, src) = match s2.recv_from(&mut buf) {
                    Ok(v) => v,
                    Err(_) => continue, // 超时/ICMP 10054 等：继续收包
                };
                if n < HDR {
                    continue;
                }
                let typ = buf[0];
                let fid = u32::from_be_bytes([buf[1], buf[2], buf[3], buf[4]]);
                let seq = u32::from_be_bytes([buf[5], buf[6], buf[7], buf[8]]);
                let total = u32::from_be_bytes([buf[9], buf[10], buf[11], buf[12]]);
                let payload = &buf[HDR..n];
                if typ == T_PUNCH {
                    let mut g = ps2.lock().unwrap();
                    if !g.contains(&src) {
                        g.push(src);
                        let _ = tx2.send(Event::Peer(src));
                    }
                    drop(g);
                    let mut m = p2.lock().unwrap();
                    if m.is_none() {
                        *m = Some(src);
                    }
                    continue;
                }
                if typ != T_FRAME && typ != T_INPUT && typ != T_CTRL && typ != T_FRAME_ROI && typ != T_H264 {
                    continue;
                }
                // 所有类型统一按 frameId 重组（CTRL/INPUT 也可能是多片大消息）
                let key = (typ as u32) << 24 | fid;
                let entry = slots.entry(key).or_default();
                entry.insert(seq, payload.to_vec());
                if entry.len() as u32 == total && total > 0 {
                    let mut merged = Vec::new();
                    for i in 0..total {
                        if let Some(c) = entry.get(&i) {
                            merged.extend_from_slice(c);
                        }
                    }
                    slots.remove(&key);
                    if slots.len() > 8 {
                        slots.clear();
                    }
                    match typ {
                        T_FRAME => { let _ = tx2.send(Event::Frame(merged)); }
                        T_FRAME_ROI => { let _ = tx2.send(Event::Roi(merged)); }
                        T_INPUT => { let _ = tx2.send(Event::Input(String::from_utf8_lossy(&merged).to_string())); }
                        T_CTRL => { let _ = tx2.send(Event::Ctrl(String::from_utf8_lossy(&merged).to_string())); }
                        T_H264 => { let _ = tx2.send(Event::H264(merged)); }
                        _ => {}
                    }
                }
            }
        });

        Ok(Node { ip, port, sock, peer, peers, frame_id, tx })
    }

    pub fn endpoint_json(&self, advertise: Option<&str>) -> serde_json::Value {
        let mut v = serde_json::json!({
            "ip": advertise.unwrap_or(&self.ip),
            "port": self.port
        });
        if let Some(p) = *self.peer.lock().unwrap() {
            v["observed_ip"] = serde_json::Value::String(p.ip().to_string());
            v["observed_port"] = serde_json::Value::Number(p.port().into());
        }
        v
    }

    pub fn punch(&self, ep: &serde_json::Value, server_host: Option<&str>) {
        let mut targets: Vec<SocketAddr> = Vec::new();
        let ip = ep.get("ip").and_then(|v| v.as_str()).unwrap_or("");
        let port = ep.get("port").and_then(|v| v.as_u64()).unwrap_or(0) as u16;
        if !ip.is_empty() && port > 0 {
            if let Ok(a) = format!("{}:{}", ip, port).parse() {
                targets.push(a);
            }
        }
        if let (Some(sh), true) = (server_host, port > 0) {
            if let Ok(a) = format!("{}:{}", sh, port).parse() {
                targets.push(a);
            }
        }
        if targets.is_empty() {
            return;
        }
        let mut hdr = [0u8; HDR];
        hdr[0] = T_PUNCH;
        for _ in 0..8 {
            for t in &targets {
                let _ = self.sock.send_to(&hdr, t);
            }
            thread::sleep(Duration::from_millis(30));
        }
        let mut g = self.peers.lock().unwrap();
        for t in targets {
            if !g.contains(&t) {
                g.push(t);
            }
        }
    }

    fn send_chunks(&self, typ: u8, payload: &[u8]) {
        self.send_chunks_n(typ, payload, 1);
    }

    fn send_chunks_n(&self, typ: u8, payload: &[u8], copies: usize) {
        let targets = self.peers.lock().unwrap().clone();
        if targets.is_empty() {
            return;
        }
        let fid = self.frame_id.fetch_add(1, Ordering::Relaxed) & 0x7FFF_FFFF;
        let size = MTU - HDR;
        let total = ((payload.len() + size - 1) / size).max(1) as u32;
        for i in 0..total {
            let start = i as usize * size;
            let end = (start + size).min(payload.len());
            let chunk = if start < payload.len() { &payload[start..end] } else { &[][..] };
            let mut pkt = Vec::with_capacity(HDR + chunk.len());
            pkt.push(typ);
            pkt.extend_from_slice(&fid.to_be_bytes());
            pkt.extend_from_slice(&i.to_be_bytes());
            pkt.extend_from_slice(&total.to_be_bytes());
            pkt.extend_from_slice(chunk);
            for t in targets.iter() {
                for _ in 0..copies {
                    let _ = self.sock.send_to(&pkt, t);
                }
            }
        }
    }

    pub fn send_input(&self, json: &str) {
        self.send_chunks(T_INPUT, json.as_bytes());
    }

    pub fn send_ctrl(&self, json: &str) {
        self.send_chunks(T_CTRL, json.as_bytes());
    }

    pub fn send_jpeg(&self, jpeg: &[u8]) {
        self.send_chunks(T_FRAME, jpeg);
    }

    pub fn send_h264(&self, data: &[u8]) {
        // 双份发送：丢包时同 frameId 覆盖，不增加解码负担
        self.send_chunks_n(T_H264, data, 2);
    }

    pub fn send_roi(&self, x: u32, y: u32, w: u32, h: u32, jpeg: &[u8]) {
        let mut p = Vec::with_capacity(16 + jpeg.len());
        p.extend_from_slice(&x.to_be_bytes());
        p.extend_from_slice(&y.to_be_bytes());
        p.extend_from_slice(&w.to_be_bytes());
        p.extend_from_slice(&h.to_be_bytes());
        p.extend_from_slice(jpeg);
        self.send_chunks(T_FRAME_ROI, &p);
    }

    pub fn keepalive(&self) {
        let targets = self.peers.lock().unwrap().clone();
        let mut hdr = [0u8; HDR];
        hdr[0] = T_PUNCH;
        for t in targets {
            let _ = self.sock.send_to(&hdr, t);
        }
    }
}

/// 抓屏 + 缩放 + JPEG（对应 UU 的采集/编码最小实现）
pub fn capture_frame(monitor: usize, scale: f32) -> anyhow::Result<(u32, u32, Vec<u8>)> {
    let monitors = xcap::Monitor::all()?;
    let m = monitors
        .get(monitor.saturating_sub(1))
        .or_else(|| monitors.first())
        .ok_or_else(|| anyhow::anyhow!("no monitor"))?;
    let img = m.capture_image()?;
    let (w, h) = (img.width(), img.height());
    let nw = ((w as f32 * scale) as u32).max(2);
    let nh = ((h as f32 * scale) as u32).max(2);
    let resized = image::imageops::resize(
        &image::DynamicImage::ImageRgba8(img),
        nw,
        nh,
        image::imageops::FilterType::Triangle,
    );
    Ok((nw, nh, resized.into_raw()))
}

pub fn encode_jpeg(w: u32, h: u32, rgba: &[u8], quality: u8) -> anyhow::Result<Vec<u8>> {
    let img = image::RgbaImage::from_raw(w, h, rgba.to_vec())
        .ok_or_else(|| anyhow::anyhow!("bad frame buffer"))?;
    let mut out = Vec::new();
    let mut cursor = Cursor::new(&mut out);
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut cursor, quality);
    enc.encode_image(&image::DynamicImage::ImageRgba8(img))?;
    Ok(out)
}

pub fn capture_jpeg(monitor: usize, scale: f32, quality: u8) -> anyhow::Result<Vec<u8>> {
    let (w, h, rgba) = capture_frame(monitor, scale)?;
    encode_jpeg(w, h, &rgba, quality)
}

/// 输入注入（Windows）：鼠标绝对移动/点击、Unicode 文本
#[cfg(windows)]
pub mod input {
    use std::ffi::c_void;

    #[repr(C)]
    struct MouseInput {
        dx: i32,
        dy: i32,
        mouse_data: u32,
        flags: u32,
        time: u32,
        extra: usize,
    }
    #[repr(C)]
    struct KeyInput {
        vk: u16,
        scan: u16,
        flags: u32,
        time: u32,
        extra: usize,
    }
    #[repr(C)]
    struct InputUnion {
        mi: MouseInput,
    }
    #[repr(C)]
    struct INPUT {
        kind: u32,
        u: InputUnion,
    }

    #[link(name = "user32")]
    extern "system" {
        fn SendInput(n: u32, p: *const INPUT, cb: i32) -> u32;
        fn SetCursorPos(x: i32, y: i32) -> i32;
        fn GetSystemMetrics(i: i32) -> i32;
    }

    const MOVE: u32 = 0x0001;
    const ABSOLUTE: u32 = 0x8000;

    pub fn mouse_move(x: i32, y: i32) {
        unsafe {
            let sw = GetSystemMetrics(0).max(1);
            let sh = GetSystemMetrics(1).max(1);
            let nx = (x as f64 * 65535.0 / sw as f64) as i32;
            let ny = (y as f64 * 65535.0 / sh as f64) as i32;
            let inp = INPUT {
                kind: 0,
                u: InputUnion {
                    mi: MouseInput { dx: nx, dy: ny, mouse_data: 0, flags: MOVE | ABSOLUTE, time: 0, extra: 0 },
                },
            };
            SendInput(1, &inp, std::mem::size_of::<INPUT>() as i32);
        }
    }

    pub fn mouse_click(x: i32, y: i32, right: bool) {
        unsafe {
            SetCursorPos(x, y);
        }
        let down = if right { 0x0008 } else { 0x0002 };
        let up = if right { 0x0010 } else { 0x0004 };
        unsafe {
            for f in [down, up] {
                let inp = INPUT {
                    kind: 0,
                    u: InputUnion { mi: MouseInput { dx: 0, dy: 0, mouse_data: 0, flags: f, time: 0, extra: 0 } },
                };
                SendInput(1, &inp, std::mem::size_of::<INPUT>() as i32);
            }
        }
    }

    pub fn type_text(s: &str) {
        unsafe {
            for ch in s.encode_utf16() {
                let mut inp: INPUT = std::mem::zeroed();
                inp.kind = 1;
                // KEYBDINPUT 布局：vk, scan, flags, time, extra
                let kb = &mut *(&mut inp.u as *mut InputUnion as *mut KeyInput);
                kb.vk = 0;
                kb.scan = ch;
                kb.flags = 0x0004; // KEYEVENTF_UNICODE
                SendInput(1, &inp, std::mem::size_of::<INPUT>() as i32);
                kb.flags = 0x0004 | 0x0002; // KEYUP
                SendInput(1, &inp, std::mem::size_of::<INPUT>() as i32);
            }
        }
    }

    pub fn _unused(_: *mut c_void) {}
}

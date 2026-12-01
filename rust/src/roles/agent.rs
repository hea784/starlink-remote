use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use starlink_rs::{capture_jpeg, Event, Node};
use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::sync::Arc;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

fn env_or(k: &str, d: &str) -> String {
    std::env::var(k).unwrap_or_else(|_| d.to_string())
}

pub async fn run(device_id: String, code: String) -> anyhow::Result<()> {
    let signal = env_or("SIGNAL_URL", "ws://127.0.0.1:8765/ws");
    let advertise = std::env::var("P2P_ADVERTISE_IP").ok();
    let fps: f64 = env_or("REMOTE_FPS", "144").parse().unwrap_or(144.0);

    let term: Arc<Mutex<Option<(Child, std::process::ChildStdin)>>> = Arc::new(Mutex::new(None));
    let recv_file: Arc<Mutex<Option<(std::fs::File, u64, String)>>> = Arc::new(Mutex::new(None));
    #[derive(Clone, Copy)]
    struct Cfg { monitor: usize, fps: f64, scale: f32, quality: u8 }
    let cfg = Arc::new(Mutex::new(Cfg { monitor: env_or("REMOTE_MONITOR","1").parse().unwrap_or(1),
        fps: env_or("REMOTE_FPS","144").parse().unwrap_or(144.0),
        scale: env_or("REMOTE_SCALE","0.45").parse().unwrap_or(0.45),
        quality: env_or("REMOTE_QUALITY","38").parse().unwrap_or(38) }));
    // 对端不支持 H.264（如 Android）时切到高帧率 JPEG 兼容流
    let jpeg_only = Arc::new(AtomicBool::new(false));
    let node = Arc::new(Node::new()?);
    println!("[agent] {} code={} endpoint={}", device_id, code, node.endpoint_json(advertise.as_deref()));

    let (ws, _) = tokio_tungstenite::connect_async(&signal).await?;
    let (mut sink, mut stream) = ws.split();

    let mut reg = json!({
        "type": "register",
        "device_id": device_id,
        "code": code,
        "endpoints": node.endpoint_json(advertise.as_deref()),
    });
    sink.send(Message::Text(reg.to_string())).await?;

    // 采集循环
    {
        let node = node.clone();
        let cfg = cfg.clone();
        let jpeg_only_outer = jpeg_only.clone();
        // 编码后端：REMOTE_CODEC=h264-native 走 DXGI+NVENC 直连（无 hwdownload）；
        // h264 走 ffmpeg NVENC；否则 MJPEG
        std::thread::spawn(move || {
            let codec = std::env::var("REMOTE_CODEC").unwrap_or_default();
            if codec == "h264-native" {
                let c0 = *cfg.lock().unwrap();
                let target_fps = c0.fps.clamp(1.0, 240.0);
                let qp: u32 = std::env::var("REMOTE_QP")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(26);
                let rc = std::env::var("REMOTE_RC").unwrap_or_else(|_| "constqp".to_string());
                // 兼容流：不支持 H.264 的客户端（旧版 Android）走 30fps JPEG
                {
                    let node = node.clone();
                    let monitor = c0.monitor;
                    let jpeg_only_c = jpeg_only_outer;
                    std::thread::spawn(move || loop {
                        let fast = jpeg_only_c.load(Ordering::Relaxed);
                        std::thread::sleep(Duration::from_millis(if fast { 33 } else { 200 }));
                        if node.endpoint_json(None).get("observed_ip").is_none() { continue; }
                        let (scale, q) = if fast { (0.45f32, 45u8) } else { (0.35f32, 40u8) };
                        if let Ok(jpg) = capture_jpeg(monitor, scale, q) {
                            node.send_jpeg(&jpg);
                        }
                    });
                }
                #[cfg(windows)]
                {
                    if let Err(e) = starlink_rs::native_h264::run_stream(
                        node.clone(),
                        c0.monitor,
                        target_fps,
                        qp,
                        &rc,
                    ) {
                        eprintln!("[agent] h264-native failed: {e:#}");
                    }
                }
                #[cfg(not(windows))]
                {
                    let _ = (target_fps, qp, rc);
                    eprintln!("[agent] h264-native 仅支持 Windows");
                }
                return;
            }
            if codec == "h264" {
                let c0 = *cfg.lock().unwrap();
                let target_fps = c0.fps.clamp(1.0, 144.0);
                let width = ((1920.0 * c0.scale) as u32).max(320);
                let mut child = match std::process::Command::new("ffmpeg")
                    .args([
                        "-hide_banner","-loglevel","error",
                        "-f","lavfi",
                        "-i",&format!("ddagrab=0,hwdownload,format=bgra,framerate={}", target_fps as u32),
                        "-vf",&format!("scale={}:-1,format=nv12", width),
                        "-c:v","h264_nvenc","-preset","p1","-tune","ull",
                        "-g","288","-rc","constqp","-qp","26",
                        "-f","h264","-",
                    ])
                    .stdout(Stdio::piped()).stderr(Stdio::null()).stdin(Stdio::null())
                    .spawn() {
                    Ok(c) => c,
                    Err(e) => { eprintln!("[agent] nvenc spawn failed: {e}"); return; }
                };
                let mut out = child.stdout.take().unwrap();
                let mut tmp = [0u8; 65536];
                let mut buf: Vec<u8> = Vec::with_capacity(1 << 18);
                let mut total: u64 = 0;
                let mut aus: u64 = 0;
                let mut last = std::time::Instant::now();
                loop {
                    match out.read(&mut tmp) {
                        Ok(0) | Err(_) => { eprintln!("[agent] nvenc stream ended"); break }
                        Ok(n) => {
                            total += n as u64;
                            buf.extend_from_slice(&tmp[..n]);
                            // 按访问单元切分：遇到新的 VCL NAL(1/5) 即切出上一个 AU
                            loop {
                                match split_au(&buf) {
                                    Some((au, consumed)) => {
                                        let has_peer = !node.endpoint_json(None).get("observed_ip").is_none();
                                        if has_peer { node.send_h264(&au); aus += 1; }
                                        buf.drain(..consumed);
                                    }
                                    None => break,
                                }
                            }
                            if last.elapsed().as_secs() >= 2 {
                                println!("[agent] h264 {:.0} KB/s au={} peer={} (nvenc)",
                                    total as f64 / 2.0 / 1024.0, aus,
                                    !node.endpoint_json(None).get("observed_ip").is_none());
                                total = 0; aus = 0; last = std::time::Instant::now();
                            }
                        }
                    }
                }
                let _ = child.kill();
                return;
            }
            let c0 = *cfg.lock().unwrap();
            let width = ((1920.0 * c0.scale) as u32).max(320);
            let q = if c0.quality <= 32 { "9" } else if c0.quality <= 45 { "7" } else { "5" };
            let target_fps = c0.fps.clamp(1.0, 144.0);
            let interval = Duration::from_secs_f64(1.0 / target_fps);
            let mut child = match std::process::Command::new("ffmpeg")
                .args([
                    "-hide_banner", "-loglevel", "error",
                    "-f", "lavfi",
                    "-i", &format!("ddagrab=0,hwdownload,format=bgra,framerate={}", ((target_fps*2.0) as u32).min(144).max(2)),
                    "-vf", &format!("scale={}:-1", width),
                    "-q:v", q, "-f", "mjpeg", "-",
                ])
                .stdout(Stdio::piped()).stderr(Stdio::null()).stdin(Stdio::null())
                .spawn()
            {
                Ok(c) => c,
                Err(e) => { eprintln!("[agent] ffmpeg spawn failed: {e}"); return; }
            };
            let mut out = child.stdout.take().unwrap();
            let mut buf: Vec<u8> = Vec::with_capacity(1 << 20);
            let mut tmp = [0u8; 65536];
            let mut sent = 0u64;
            let mut last_report = std::time::Instant::now();
            let mut last_send = std::time::Instant::now() - interval;
            loop {
                let n = match out.read(&mut tmp) { Ok(0) | Err(_) => break, Ok(k) => k };
                buf.extend_from_slice(&tmp[..n]);
                loop {
                    let start = match find_soi(&buf) { Some(p) => p, None => break };
                    let end = match find_eoi(&buf, start + 2) { Some(p) => p, None => break };
                    let frame = buf[start..end + 2].to_vec();
                    buf.drain(..end + 2);
                    // 严格按目标帧率节流，避免 UDP 洪泛
                    if last_send.elapsed().as_secs_f64() < interval.as_secs_f64() * 0.9 { continue; }
                    if !node.endpoint_json(None).get("observed_ip").is_none() {
                        node.send_jpeg(&frame);
                        sent += 1;
                        last_send = std::time::Instant::now();
                    }
                }
                if last_report.elapsed().as_secs() >= 2 {
                    println!("[agent] fps≈{:.1} (target {:.0}) sent #{} (ddagrab mjpeg)",
                        sent as f64 / 2.0, target_fps, sent);
                    sent = 0;
                    last_report = std::time::Instant::now();
                }
                if buf.len() > 4 * 1024 * 1024 { buf.clear(); }
            }
            let _ = child.kill();
        });
    }

    let term2 = term.clone();
    let recv_file2 = recv_file.clone();
    let cfg2 = cfg.clone();
    let node2 = node.clone();
    let mut ev = node.tx.subscribe();
    tokio::spawn(async move {
        while let Ok(e) = ev.recv().await {
            match e {
                Event::Input(txt) => {
                    if let Ok(v) = serde_json::from_str::<Value>(&txt) {
                        apply_input(&v);
                    }
                }
                Event::Ctrl(txt) => {
                    if let Ok(v) = serde_json::from_str::<Value>(&txt) {
                        match v.get("a").and_then(|x| x.as_str()) {
                            Some("term_open") => {
                                let mut g = term2.lock().unwrap();
                                if g.is_none() {
                                    if let Ok(mut child) = Command::new("cmd.exe")
                                        .args(["/Q", "/K", "chcp 65001>nul"])
                                        .stdin(Stdio::piped())
                                        .stdout(Stdio::piped())
                                        .stderr(Stdio::piped())
                                        .spawn()
                                    {
                                        let mut out = child.stdout.take().unwrap();
                                        let mut err = child.stderr.take().unwrap();
                                        let stdin = child.stdin.take().unwrap();
                                        let n = node2.clone();
                                        std::thread::spawn(move || {
                                            let mut buf = [0u8; 4096];
                                            loop {
                                                match out.read(&mut buf) {
                                                    Ok(0) | Err(_) => break,
                                                    Ok(k) => {
                                                        let s = String::from_utf8_lossy(&buf[..k]).to_string();
                                                        n.send_ctrl(&serde_json::json!({"a":"term_out","s":s}).to_string());
                                                    }
                                                }
                                            }
                                        });
                                        let n2 = node2.clone();
                                        std::thread::spawn(move || {
                                            let mut buf = [0u8; 4096];
                                            loop {
                                                match err.read(&mut buf) {
                                                    Ok(0) | Err(_) => break,
                                                    Ok(k) => {
                                                        let s = String::from_utf8_lossy(&buf[..k]).to_string();
                                                        n2.send_ctrl(&serde_json::json!({"a":"term_out","s":s}).to_string());
                                                    }
                                                }
                                            }
                                        });
                                        *g = Some((child, stdin));
                                    }
                                }
                            }
                            Some("term_in") => {
                                if let Some(s) = v.get("s").and_then(|x| x.as_str()) {
                                    let mut g = term2.lock().unwrap();
                                    if let Some((_, stdin)) = g.as_mut() {
                                        let _ = stdin.write_all(s.as_bytes());
                                        let _ = stdin.flush();
                                    }
                                }
                            }
                            Some("term_close") => {
                                let mut g = term2.lock().unwrap();
                                if let Some((mut c, _)) = g.take() {
                                    let _ = c.kill();
                                }
                            }
                            Some("cfg_set") => {
                                let mut c = cfg2.lock().unwrap();
                                if let Some(v) = v.get("monitor").and_then(|x| x.as_u64()) { c.monitor = v as usize; }
                                if let Some(v) = v.get("fps").and_then(|x| x.as_f64()) { c.fps = v; }
                                if let Some(v) = v.get("scale").and_then(|x| x.as_f64()) { c.scale = v as f32; }
                                if let Some(v) = v.get("quality").and_then(|x| x.as_u64()) { c.quality = v as u8; }
                            }
                            Some("file_begin") => {
                                let name = v.get("name").and_then(|x| x.as_str()).unwrap_or("recv.bin");
                                let dir = dirs_download();
                                let _ = std::fs::create_dir_all(&dir);
                                let path = dir.join(name);
                                if let Ok(f) = std::fs::File::create(&path) {
                                    *recv_file2.lock().unwrap() = Some((f, 0, path.to_string_lossy().to_string()));
                                }
                            }
                            Some("file_chunk") => {
                                if let Some(b64) = v.get("d").and_then(|x| x.as_str()) {
                                    if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64) {
                                        let mut g = recv_file2.lock().unwrap();
                                        if let Some((f, n, _)) = g.as_mut() {
                                            use std::io::Write as _;
                                            let _ = f.write_all(&bytes);
                                            *n += bytes.len() as u64;
                                        }
                                    }
                                }
                            }
                            Some("file_end") => {
                                let mut g = recv_file2.lock().unwrap();
                                if let Some((_, n, path)) = g.take() {
                                    let _ = node2.send_ctrl(&serde_json::json!({"a":"file_done","path":path,"size":n}).to_string());
                                }
                            }
                            _ => {}
                        }
                        if v.get("a").and_then(|x| x.as_str()) == Some("clip_set") {
                            if let Some(s) = v.get("s").and_then(|x| x.as_str()) {
                                if let Ok(mut cb) = arboard::Clipboard::new() {
                                    let _ = cb.set_text(s.to_string());
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    });

    while let Some(Ok(msg)) = stream.next().await {
        let text = match msg {
            Message::Text(t) => t,
            Message::Close(_) => break,
            _ => continue,
        };
        let v: Value = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(_) => continue,
        };
        match v.get("type").and_then(|x| x.as_str()).unwrap_or("") {
            "incoming" => {
                if let Some(arr) = v.get("caps").and_then(|x| x.as_array()) {
                    let has_h264 = arr.iter().any(|c| c.as_str() == Some("h264"));
                    jpeg_only.store(!has_h264, Ordering::Relaxed);
                }
                let room = v.get("room").cloned().unwrap_or(json!(""));
                let reply = json!({"type":"accept","room":room});
                sink.send(Message::Text(reply.to_string())).await?;
            }
            "peer_endpoint" => {
                if let Some(ep) = v.get("endpoint") {
                    let host = signal
                        .split("//")
                        .nth(1)
                        .and_then(|s| s.split(':').next())
                        .unwrap_or("127.0.0.1")
                        .to_string();
                    node.punch(ep, Some(&host));
                }
            }
            "hungup" => { jpeg_only.store(false, Ordering::Relaxed); }
            _ => {}
        }
        // 周期性重发注册（带最新 endpoint）
        reg["endpoints"] = node.endpoint_json(advertise.as_deref());
        let _ = sink.send(Message::Text(json!({"type":"update_endpoints","endpoints":reg["endpoints"].clone()}).to_string())).await;
    }
    Ok(())
}

/// 找 Annex B 起始码
fn find_start_code(buf: &[u8], from: usize) -> Option<(usize, usize)> {
    let mut i = from;
    while i + 3 <= buf.len() {
        if buf[i] == 0 && buf[i+1] == 0 && buf[i+2] == 1 { return Some((i, 3)); }
        if i + 4 <= buf.len() && buf[i] == 0 && buf[i+1] == 0 && buf[i+2] == 0 && buf[i+3] == 1 { return Some((i, 4)); }
        i += 1;
    }
    None
}

/// 从缓冲区切出一个完整 AU（下一 AU 的首个 VCL NAL 之前）
fn split_au(buf: &[u8]) -> Option<(Vec<u8>, usize)> {
    let (s0, sc0) = find_start_code(buf, 0)?;
    let mut pos = s0 + sc0;
    let mut seen_vcl = false;
    while let Some((s, sc)) = find_start_code(buf, pos) {
        let nal_type = *buf.get(s + sc)? & 0x1F;
        let is_vcl = nal_type == 1 || nal_type == 5;
        if is_vcl && seen_vcl {
            return Some((buf[..s].to_vec(), s));
        }
        if is_vcl { seen_vcl = true; }
        pos = s + sc;
    }
    None
}

fn find_soi(buf: &[u8]) -> Option<usize> {
    buf.windows(3).position(|w| w == [0xFF, 0xD8, 0xFF])
}

fn find_eoi(buf: &[u8], from: usize) -> Option<usize> {
    if from >= buf.len() { return None; }
    buf[from..].windows(2).position(|w| w == [0xFF, 0xD9]).map(|p| from + p)
}

fn dirs_download() -> std::path::PathBuf {
    std::env::var("USERPROFILE")
        .map(|h| std::path::PathBuf::from(h).join("Downloads").join("StarlinkRemote"))
        .unwrap_or_else(|_| std::path::PathBuf::from("StarlinkRemote"))
}

fn apply_input(v: &Value) {
    let t = v.get("t").and_then(|x| x.as_str()).unwrap_or("");
    let x = v.get("x").and_then(|x| x.as_i64()).unwrap_or(0) as i32;
    let y = v.get("y").and_then(|x| x.as_i64()).unwrap_or(0) as i32;
    #[cfg(windows)]
    match t {
        "move" => starlink_rs::input::mouse_move(x, y),
        "click" => starlink_rs::input::mouse_click(x, y, false),
        "type" => {
            if let Some(s) = v.get("s").and_then(|x| x.as_str()) {
                starlink_rs::input::type_text(s);
            }
        }
        _ => {}
    }
    #[cfg(not(windows))]
    {
        let _ = (t, x, y);
    }
}

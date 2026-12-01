use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use starlink_rs::{capture_jpeg, Event, Node};
use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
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
        tokio::spawn(async move {
            let mut sent = 0u64;
            let mut last = std::time::Instant::now();
            loop {
                let c = *cfg.lock().unwrap();
                let has_peer = !node.endpoint_json(None).get("observed_ip").is_none();
                if has_peer {
                    match capture_jpeg(c.monitor, c.scale, c.quality) {
                        Ok(jpg) => {
                            node.send_jpeg(&jpg);
                            sent += 1;
                        }
                        Err(e) => eprintln!("[agent] capture error: {e}"),
                    }
                }
                if last.elapsed().as_secs() >= 2 {
                    println!("[agent] fps≈{:.1} (target {:.0}) sent #{}", sent as f64 / 2.0, fps, sent);
                    sent = 0;
                    last = std::time::Instant::now();
                }
                let interval = Duration::from_secs_f64(1.0 / c.fps.clamp(1.0, 144.0));
                tokio::time::sleep(interval).await;
            }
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
            "hungup" => {}
            _ => {}
        }
        // 周期性重发注册（带最新 endpoint）
        reg["endpoints"] = node.endpoint_json(advertise.as_deref());
        let _ = sink.send(Message::Text(json!({"type":"update_endpoints","endpoints":reg["endpoints"].clone()}).to_string())).await;
    }
    Ok(())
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

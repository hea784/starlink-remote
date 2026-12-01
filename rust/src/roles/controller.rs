use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use starlink_rs::{capture_jpeg, encode_jpeg, Event, Node};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio_tungstenite::tungstenite::Message as TMsg;

#[derive(Debug)]
enum UserEvent { Drag, Minimize, Maximize, Close }

struct St {
    node: Arc<Node>,
    status: Mutex<String>,
    connected: Mutex<bool>,
    peers: Mutex<Vec<Value>>,
    last: Mutex<Option<Vec<u8>>>,
    dec_tx: Mutex<Option<std::sync::mpsc::Sender<Vec<u8>>>>,
    h264_q: Mutex<std::collections::VecDeque<Vec<u8>>>,
    sig_tx: Mutex<Option<tokio::sync::mpsc::UnboundedSender<String>>>,
    canvas: Mutex<Option<image::RgbaImage>>,
    clip: Mutex<String>,
    term: Mutex<String>,
    proxy: tao::event_loop::EventLoopProxy<UserEvent>,
    my_id: String,
    my_code: String,
}

type S = Arc<St>;

fn env_or(k: &str, d: &str) -> String {
    std::env::var(k).unwrap_or_else(|_| d.to_string())
}

pub async fn run() -> anyhow::Result<()> {
    let ui_dir = std::env::var("UI_DIR").unwrap_or_else(|_| {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("ui").to_string_lossy().to_string()))
            .unwrap_or_else(|| "ui".into())
    });
    let port: u16 = env_or("UI_PORT", "8800").parse().unwrap_or(8800);
    let signal = env_or("SIGNAL_URL", "ws://127.0.0.1:8765/ws");

    let event_loop = tao::event_loop::EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let node = Arc::new(Node::new()?);
    let st = Arc::new(St {
        node: node.clone(),
        status: Mutex::new("idle".into()),
        connected: Mutex::new(false),
        peers: Mutex::new(vec![]),
        last: Mutex::new(None),
        dec_tx: Mutex::new(None),
        h264_q: Mutex::new(std::collections::VecDeque::new()),
        sig_tx: Mutex::new(None),
        canvas: Mutex::new(None),
        clip: Mutex::new(String::new()),
        term: Mutex::new(String::new()),
        proxy: proxy.clone(),
        my_id: env_or("DEVICE_ID", "LOCAL-PC"),
        my_code: env_or("DEVICE_CODE", "123456"),
    });

    // 帧
    {
        let st = st.clone();
        let mut ev = node.tx.subscribe();
        tokio::spawn(async move {
            while let Ok(e) = ev.recv().await {
                match e {
                    Event::Frame(f) => {
                        if let Ok(img) = image::load_from_memory(&f) {
                            *st.canvas.lock().await = Some(img.to_rgba8());
                        }
                        *st.last.lock().await = Some(f);
                    }
                    Event::H264(d) => {
                        let mut q = st.h264_q.lock().await;
                        q.push_back(d);
                        while q.len() > 240 { q.pop_front(); }
                    }
                    Event::Roi(payload) => {
                        if payload.len() > 16 {
                            let x = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
                            let y = u32::from_be_bytes([payload[4], payload[5], payload[6], payload[7]]);
                            let w = u32::from_be_bytes([payload[8], payload[9], payload[10], payload[11]]);
                            let h = u32::from_be_bytes([payload[12], payload[13], payload[14], payload[15]]);
                            if let Ok(patch) = image::load_from_memory(&payload[16..]) {
                                let patch = patch.to_rgba8();
                                let mut g = st.canvas.lock().await;
                                if let Some(canvas) = g.as_mut() {
                                    for row in 0..h.min(patch.height()) {
                                        for col in 0..w.min(patch.width()) {
                                            let px = patch.get_pixel(col, row);
                                            if x + col < canvas.width() && y + row < canvas.height() {
                                                canvas.put_pixel(x + col, y + row, *px);
                                            }
                                        }
                                    }
                                    let (cw, ch) = (canvas.width(), canvas.height());
                                    let raw = canvas.clone().into_raw();
                                    if let Ok(jpg) = encode_jpeg(cw, ch, &raw, 42) {
                                        *st.last.lock().await = Some(jpg);
                                    }
                                }
                            }
                        }
                    }
                    Event::Ctrl(t) => {
                        if let Ok(v) = serde_json::from_str::<Value>(&t) {
                            if v.get("a").and_then(|x| x.as_str()) == Some("term_out") {
                                let s2 = v.get("s").and_then(|x| x.as_str()).unwrap_or("");
                                let mut t = st.term.lock().await;
                                t.push_str(s2);
                                if t.len() > 60000 {
                                    let cut = t.len() - 60000;
                                    *t = t[cut..].to_string();
                                }
                            }
                            if v.get("a").and_then(|x| x.as_str()) == Some("clip_data") {
                                *st.clip.lock().await =
                                    v.get("s").and_then(|x| x.as_str()).unwrap_or("").to_string();
                            }
                        }
                    }
                    _ => {}
                }
            }
        });
    }

    // 信令
    {
        let st = st.clone();
        let signal = signal.clone();
        tokio::spawn(async move {
            loop {
                if let Err(e) = signaling_loop(st.clone(), &signal).await {
                    eprintln!("[ctl] signaling: {e}");
                    *st.status.lock().await = "fail:信令服务器不可达".into();
                }
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
        });
    }

    let app = Router::new()
        .route("/rpc", get(rpc))
        .route("/", get(root))
        .route("/*path", get(static_file))
        .with_state((st.clone(), ui_dir.clone()));

    // 单一客户端：同一个 exe 以 --hub / --agent 角色拉起后台进程
    {
        use std::net::TcpStream;
        let exe = std::env::current_exe().ok();
        if TcpStream::connect("127.0.0.1:8765").is_err() {
            if let Some(p) = &exe {
                let _ = std::process::Command::new(p).arg("--hub").spawn();
                std::thread::sleep(Duration::from_millis(900));
                println!("[ctl] embedded hub started");
            }
        }
        if let Some(p) = &exe {
            let _ = std::process::Command::new(p).arg("--agent").spawn();
            println!("[ctl] embedded agent started");
        }
    }

    let addr = format!("127.0.0.1:{port}");
    let url = format!("http://{addr}");
    // 本地服务在后台线程，主线程跑内嵌 WebView2 窗口（不是浏览器）
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async move {
            let listener = tokio::net::TcpListener::bind(&addr).await.unwrap();
            axum::serve(listener, app).await.unwrap();
        });
    });
    std::thread::sleep(Duration::from_millis(700));

    use tao::dpi::LogicalSize;
    use tao::event_loop::ControlFlow;
    use tao::window::WindowBuilder;
    let window = WindowBuilder::new()
        .with_title("星联远程")
        .with_decorations(false)
        .with_inner_size(LogicalSize::new(1150.0, 850.0))
        .with_min_inner_size(LogicalSize::new(900.0, 640.0))
        .build(&event_loop)?;
    let _webview = wry::WebViewBuilder::new()
        .with_url(&url)
        .with_devtools(false)
        .with_ipc_handler({
            let proxy = proxy.clone();
            move |req: wry::http::Request<String>| {
                let ev = match req.body().as_str() {
                    "drag" => Some(UserEvent::Drag),
                    "min" => Some(UserEvent::Minimize),
                    "max" => Some(UserEvent::Maximize),
                    "close" => Some(UserEvent::Close),
                    _ => None,
                };
                if let Some(e) = ev { let _ = proxy.send_event(e); }
            }
        })
        .build(&window)?;
    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            tao::event::Event::UserEvent(UserEvent::Drag) => { let _ = window.drag_window(); }
            tao::event::Event::UserEvent(UserEvent::Minimize) => window.set_minimized(true),
            tao::event::Event::UserEvent(UserEvent::Maximize) => {
                let now = window.is_maximized();
                window.set_maximized(!now);
            }
            tao::event::Event::UserEvent(UserEvent::Close) => *control_flow = ControlFlow::Exit,
            _ => {}
        }
    });
}

fn run_decoder(rx: std::sync::mpsc::Receiver<Vec<u8>>, st: S) {
    use std::io::{Read, Write};
    let mut child = match std::process::Command::new("ffmpeg")
        .args(["-hide_banner","-loglevel","error","-f","h264","-i","-","-f","mjpeg","-q:v","5","-"])
        .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null()).spawn() {
        Ok(c) => c, Err(_) => return,
    };
    let mut stdin = child.stdin.take().unwrap();
    let mut out = child.stdout.take().unwrap();
    let st2 = st.clone();
    std::thread::spawn(move || {
        let mut buf: Vec<u8> = Vec::with_capacity(1<<20);
        let mut tmp = [0u8; 65536];
        loop {
            match out.read(&mut tmp) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    buf.extend_from_slice(&tmp[..n]);
                    loop {
                        let s = match find_soi(&buf) { Some(p) => p, None => break };
                        let e = match find_eoi(&buf, s+2) { Some(p) => p, None => break };
                        let f = buf[s..e+2].to_vec();
                        buf.drain(..e+2);
                        if let Ok(mut g) = st2.last.try_lock() { *g = Some(f); }
                    }
                    if buf.len() > 8*1024*1024 { buf.clear(); }
                }
            }
        }
    });
    while let Ok(d) = rx.recv() {
        if stdin.write_all(&d).is_err() { break; }
        let _ = stdin.flush();
    }
}

fn find_soi(buf: &[u8]) -> Option<usize> { buf.windows(3).position(|w| w == [0xFF,0xD8,0xFF]) }
fn find_eoi(buf: &[u8], from: usize) -> Option<usize> {
    if from >= buf.len() { return None; }
    buf[from..].windows(2).position(|w| w == [0xFF,0xD9]).map(|p| from+p)
}

async fn signaling_loop(st: S, signal: &str) -> anyhow::Result<()> {
    let (ws, _) = tokio_tungstenite::connect_async(signal).await?;
    let (mut sink, mut stream) = ws.split();
    let (tx_out, mut rx_out) = tokio::sync::mpsc::unbounded_channel::<String>();
    *st.sig_tx.lock().await = Some(tx_out);
    let reg = json!({
        "type":"register",
        "device_id": st.my_id,
        "code": st.my_code,
        "caps": ["roi","h264"],
        "endpoints": st.node.endpoint_json(None),
    });
    sink.send(TMsg::Text(reg.to_string())).await?;
    sink.send(TMsg::Text(json!({"type":"list_peers"}).to_string())).await?;
    let tx_poll = st.sig_tx.lock().await.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(3)).await;
            if let Some(t) = &tx_poll {
                if t.send(json!({"type":"list_peers"}).to_string()).is_err() { break; }
            } else { break; }
        }
    });
    tokio::spawn(async move {
        while let Some(m) = rx_out.recv().await {
            if sink.send(TMsg::Text(m)).await.is_err() { break; }
        }
    });

    let st2 = st.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(8)).await;
            st2.node.keepalive();
        }
    });

    while let Some(Ok(msg)) = stream.next().await {
        let text = match msg {
            TMsg::Text(t) => t,
            TMsg::Close(_) => break,
            _ => continue,
        };
        let v: Value = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(_) => continue,
        };
        match v.get("type").and_then(|x| x.as_str()).unwrap_or("") {
            "peers" => {
                if let Some(arr) = v.get("peers").and_then(|x| x.as_array()) {
                    *st.peers.lock().await = arr.clone();
                }
            }
            "peer_endpoint" => {
                if let Some(ep) = v.get("endpoint") {
                    st.node.punch(ep, Some("127.0.0.1"));
                }
            }
            "accepted" => {
                *st.status.lock().await = "connected".into();
                *st.connected.lock().await = true;
            }
            "call_fail" => {
                let r = v.get("reason").and_then(|x| x.as_str()).unwrap_or("");
                *st.status.lock().await = format!("fail:{r}");
            }
            "hungup" => {
                *st.status.lock().await = "idle".into();
                *st.connected.lock().await = false;
            }
            _ => {}
        }
    }
    Ok(())
}

async fn root(State((_st, ui_dir)): State<(S, String)>) -> impl IntoResponse {
    let p = std::path::Path::new(&ui_dir).join("index.html");
    match std::fs::read(p) {
        Ok(b) => ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], b).into_response(),
        Err(_) => "ui/index.html not found".into_response(),
    }
}

async fn static_file(Path(path): Path<String>, State((_st, ui_dir)): State<(S, String)>) -> Response {
    let full = std::path::Path::new(&ui_dir).join(path.replace("..", ""));
    match std::fs::read(&full) {
        Ok(b) => {
            let ct = match full.extension().and_then(|e| e.to_str()).unwrap_or("") {
                "css" => "text/css",
                "js" => "application/javascript",
                "png" => "image/png",
                "svg" => "image/svg+xml",
                "ico" => "image/x-icon",
                _ => "application/octet-stream",
            };
            ([(header::CONTENT_TYPE, ct)], b).into_response()
        }
        Err(_) => (axum::http::StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

async fn rpc(ws: WebSocketUpgrade, State((st, _ui)): State<(S, String)>) -> impl IntoResponse {
    ws.on_upgrade(move |s| rpc_loop(s, st))
}

async fn rpc_loop(socket: WebSocket, st: S) {
    let (mut sink, mut stream) = socket.split();
    while let Some(Ok(msg)) = stream.next().await {
        let text = match msg {
            Message::Text(t) => t,
            _ => continue,
        };
        let req: Value = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let id = req.get("id").cloned().unwrap_or(json!(0));
        let m = req.get("method").and_then(|x| x.as_str()).unwrap_or("");
        let p = req.get("params").cloned().unwrap_or(json!(null));
        let res = dispatch(&st, m, p).await;
        let out = json!({"id": id, "result": res});
        if sink.send(Message::Text(out.to_string())).await.is_err() {
            break;
        }
    }
}

async fn dispatch(st: &S, m: &str, p: Value) -> Value {
    match m {
        "getState" => json!({
            "device_id": st.my_id,
            "code": st.my_code,
            "peers": *st.peers.lock().await,
            "room": null,
            "status": *st.status.lock().await,
            "connected": *st.connected.lock().await,
        }),
        "listPeers" => json!(*st.peers.lock().await),
        "call" => {
            *st.status.lock().await = "calling".into();
            if let Some(tx) = st.sig_tx.lock().await.as_ref() {
                let (id, code) = if let Some(a) = p.as_array() {
                    (a.first().and_then(|x| x.as_str()).unwrap_or("").to_string(),
                     a.get(1).and_then(|x| x.as_str()).unwrap_or("").to_string())
                } else {
                    (p.get("id").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                     p.get("code").and_then(|x| x.as_str()).unwrap_or("").to_string())
                };
                let _ = tx.send(json!({"type":"call","target":id,"code":code}).to_string());
            }
            json!(true)
        }
        "hangup" => {
            *st.status.lock().await = "idle".into();
            *st.connected.lock().await = false;
            if let Some(tx) = st.sig_tx.lock().await.as_ref() {
                let _ = tx.send(json!({"type":"hangup","room":""}).to_string());
            }
            json!(true)
        }
        "pollFrame" => {
            let f = st.last.lock().await.take();
            match f {
                Some(b) => json!(base64::engine::general_purpose::STANDARD.encode(b)),
                None => json!(null),
            }
        }
        "sendInput" => {
            if let Some(s) = p.as_str() {
                st.node.send_input(s);
            }
            json!(true)
        }
        "requestClip" => {
            st.node.send_ctrl("{\"a\":\"clip_req\"}");
            json!(true)
        }
        "getClip" => json!(*st.clip.lock().await),
        "sendClip" => {
            if let Some(s) = p.as_str() {
                st.node.send_ctrl(&json!({"a":"clip_set","s":s}).to_string());
            }
            json!(true)
        }
        "snap" => {
            let p = std::env::temp_dir().join(format!("starlink_{}.png", rand::random::<u32>()));
            match capture_jpeg(1, 1.0, 90) {
                Ok(j) => match image::load_from_memory(&j) {
                    Ok(img) => {
                        let _ = img.save(&p);
                        json!(p.to_string_lossy().to_string())
                    }
                    Err(e) => json!(format!("ERR:{e}")),
                },
                Err(e) => json!(format!("ERR:{e}")),
            }
        }
        "localShot" => match capture_jpeg(1, 0.4, 45) {
            Ok(j) => json!(base64::engine::general_purpose::STANDARD.encode(j)),
            Err(_) => json!(null),
        },
        "pollH264" => {
            let mut q = st.h264_q.lock().await;
            match q.pop_front() {
                Some(au) => json!(base64::engine::general_purpose::STANDARD.encode(au)),
                None => json!(null),
            }
        }
        "sendCfg" => {
            if p.is_object() {
                let mut v = p.clone();
                v["a"] = json!("cfg_set");
                st.node.send_ctrl(&v.to_string());
            }
            json!(true)
        }
        "fileBegin" => {
            if let Some(name) = p.get("name").and_then(|x| x.as_str()) {
                st.node.send_ctrl(&json!({"a":"file_begin","name":name}).to_string());
            }
            json!(true)
        }
        "fileChunk" => {
            if let Some(d) = p.get("d").and_then(|x| x.as_str()) {
                st.node.send_ctrl(&json!({"a":"file_chunk","d":d}).to_string());
            }
            json!(true)
        }
        "fileEnd" => {
            st.node.send_ctrl("{\"a\":\"file_end\"}");
            json!(true)
        }
        "termOpen" => {
            st.node.send_ctrl("{\"a\":\"term_open\"}");
            json!(true)
        }
        "termIn" => {
            if let Some(s) = p.as_str() {
                st.node.send_ctrl(&json!({"a":"term_in","s":s}).to_string());
            }
            json!(true)
        }
        "termClose" => {
            st.node.send_ctrl("{\"a\":\"term_close\"}");
            *st.term.lock().await = String::new();
            json!(true)
        }
        "getTerm" => json!(*st.term.lock().await),
        "minimize" => { let _ = st.proxy.send_event(UserEvent::Minimize); json!(true) }
        "toggleMaximize" => { let _ = st.proxy.send_event(UserEvent::Maximize); json!(true) }
        "closeApp" => { let _ = st.proxy.send_event(UserEvent::Close); json!(true) }
        _ => json!(null),
    }
}

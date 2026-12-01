#![windows_subsystem = "windows"]
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, Mutex};

#[derive(Default)]
struct Room {
    controller: String,
    target: String,
}

struct Peer {
    code: String,
    caps: serde_json::Value,
    endpoints: Value,
    tx: mpsc::UnboundedSender<String>,
}

type Peers = Arc<Mutex<HashMap<String, Peer>>>;
type Rooms = Arc<Mutex<HashMap<String, Room>>>;

#[derive(Clone)]
struct AppState {
    peers: Peers,
    rooms: Rooms,
}

fn send(tx: &mpsc::UnboundedSender<String>, v: Value) {
    let _ = tx.send(v.to_string());
}

async fn ws_handler(ws: WebSocketUpgrade, State(st): State<AppState>) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle(socket, st))
}

async fn handle(socket: WebSocket, st: AppState) {
    let (mut sink, mut stream) = socket.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        while let Some(s) = rx.recv().await {
            if sink.send(Message::Text(s)).await.is_err() {
                break;
            }
        }
    });

    let mut me: Option<String> = None;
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
        let typ = v.get("type").and_then(|x| x.as_str()).unwrap_or("");
        match typ {
            "register" => {
                let id = v.get("device_id").and_then(|x| x.as_str()).unwrap_or("").to_uppercase();
                let code = v.get("code").and_then(|x| x.as_str()).unwrap_or("").to_string();
                let ep = v.get("endpoints").cloned().unwrap_or(json!({}));
                st.peers.lock().await.insert(
                    id.clone(),
                    Peer { code: code.clone(), caps: v.get("caps").cloned().unwrap_or(json!([])), endpoints: ep, tx: tx.clone() },
                );
                send(&tx, json!({"type":"registered","device_id":id,"code":code}));
                me = Some(id);
            }
            "update_endpoints" => {
                if let Some(id) = &me {
                    if let Some(p) = st.peers.lock().await.get_mut(id) {
                        p.endpoints = v.get("endpoints").cloned().unwrap_or(json!({}));
                    }
                }
            }
            "list_peers" => {
                let peers = st.peers.lock().await;
                let list: Vec<Value> = peers
                    .iter()
                    .filter(|(k, _)| Some(*k) != me.as_ref())
                    .map(|(k, p)| json!({"device_id": k, "code": p.code}))
                    .collect();
                send(&tx, json!({"type":"peers","peers":list}));
            }
            "call" => {
                let target = v.get("target").and_then(|x| x.as_str()).unwrap_or("").to_uppercase();
                let code = v.get("code").and_then(|x| x.as_str()).unwrap_or("");
                let peers = st.peers.lock().await;
                match peers.get(&target) {
                    None => send(&tx, json!({"type":"call_fail","reason":"设备不在线"})),
                    Some(p) if p.code != code => {
                        send(&tx, json!({"type":"call_fail","reason":"验证码错误"}))
                    }
                    Some(p) => {
                        let room = format!("{:08x}", rand::random::<u32>());
                        let from = me.clone().unwrap_or_default();
                        let my_caps = peers.get(&from).map(|x| x.caps.clone()).unwrap_or(json!([]));
                        send(&p.tx, json!({"type":"incoming","room":room,"from":from,"caps":my_caps}));
                        send(&tx, json!({"type":"calling","room":room}));
                        let target_ep = p.endpoints.clone();
                        let target_caps = p.caps.clone();
                        let my_ep = peers.get(&from).map(|x| x.endpoints.clone()).unwrap_or(json!({}));
                        send(&tx, json!({"type":"peer_endpoint","room":room,"endpoint":target_ep,"caps":target_caps}));
                        send(&p.tx, json!({"type":"peer_endpoint","room":room,"endpoint":my_ep}));
                        st.rooms.lock().await.insert(
                            room,
                            Room { controller: from, target: target.clone() },
                        );
                    }
                }
            }
            "accept" => {
                let room = v.get("room").and_then(|x| x.as_str()).unwrap_or("").to_string();
                let rooms = st.rooms.lock().await;
                if let Some(r) = rooms.get(&room) {
                    if let Some(p) = st.peers.lock().await.get(&r.controller) {
                        send(&p.tx, json!({"type":"accepted","room":room}));
                    }
                }
            }
            "hangup" => {
                let room = v.get("room").and_then(|x| x.as_str()).unwrap_or("").to_string();
                if let Some(r) = st.rooms.lock().await.remove(&room) {
                    let peers = st.peers.lock().await;
                    for who in [r.controller, r.target] {
                        if let Some(p) = peers.get(&who) {
                            send(&p.tx, json!({"type":"hungup","room":room}));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    if let Some(id) = me {
        st.peers.lock().await.remove(&id);
    }
}

async fn health(State(st): State<AppState>) -> impl IntoResponse {
    let p = st.peers.lock().await.len();
    let r = st.rooms.lock().await.len();
    axum::Json(json!({"ok": true, "peers": p, "rooms": r}))
}

async fn udp_echo() {
    let sock = match UdpSocket::bind("0.0.0.0:8765").await {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[hub] udp echo bind failed: {e}");
            return;
        }
    };
    let mut buf = [0u8; 256];
    loop {
        if let Ok((n, src)) = sock.recv_from(&mut buf).await {
            let _ = n;
            let reply = format!("{}:{}", src.ip(), src.port());
            let _ = sock.send_to(reply.as_bytes(), src).await;
        }
    }
}

pub async fn run() -> anyhow::Result<()> {
    let addr: SocketAddr = std::env::var("HUB_ADDR")
        .unwrap_or_else(|_| "0.0.0.0:8765".into())
        .parse()?;
    tokio::spawn(udp_echo());
    let st = AppState {
        peers: Arc::new(Mutex::new(HashMap::new())),
        rooms: Arc::new(Mutex::new(HashMap::new())),
    };
    let app = Router::new()
        .route("/ws", get(ws_handler))
        .route("/health", get(health))
        .with_state(st);
    println!("[hub] listening on {addr}");
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app).await?;
    Ok(())
}

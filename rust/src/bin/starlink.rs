#![windows_subsystem = "windows"]

#[path = "../roles/hub.rs"]
mod hub;
#[path = "../roles/agent.rs"]
mod agent;
#[path = "../roles/controller.rs"]
mod controller;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--hub") {
        return hub::run().await;
    }
    if let Some(pos) = args.iter().position(|a| a == "--agent") {
        let id = args.get(pos + 1).cloned().unwrap_or_else(|| "THIS-PC".to_string());
        let code = args.get(pos + 2).cloned().unwrap_or_else(|| "123456".to_string());
        return agent::run(id, code).await;
    }
    controller::run().await
}

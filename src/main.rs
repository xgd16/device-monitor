//! device-monitor 服务端可执行入口。
//!
//! 业务逻辑位于 `device_monitor_server` 库，入口只负责启动与错误退出码。

#[tokio::main]
async fn main() {
    if let Err(e) = device_monitor_server::run().await {
        eprintln!("device-monitor-server 启动失败: {e:#}");
        std::process::exit(1);
    }
}

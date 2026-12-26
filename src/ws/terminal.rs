//! Web 终端 WebSocket 模块
//!
//! 客户端连接 `/ws/terminal` 后获得独立 PTY shell 会话。
//! 协议：客户端 Binary → PTY 输入；Text JSON resize → 调整终端尺寸；ping → pong 心跳；
//! 服务端 Binary ← PTY 输出；Text JSON exit ← 进程退出通知。
//!
//! 服务端在 [`IDLE_TIMEOUT`] 内收不到任何客户端消息会主动断开，回收 PTY。
//! 手机休眠/切网时 TCP 不会立刻报错，不做这一步的话已死的会话会一直占着
//! [`MAX_SESSIONS_PER_IP`] 名额，前端重连全部被 429 拒绝。

use axum::extract::ConnectInfo;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use futures_util::{SinkExt, StreamExt};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use serde::Deserialize;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::SocketAddr;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::error::TrySendError;
use tokio::time::{MissedTickBehavior, interval};

const MAX_SESSIONS_PER_IP: usize = 5;
/// 前端每 20 秒发一次 ping；超过这个时长没收到任何消息就认为连接已死
const IDLE_TIMEOUT: Duration = Duration::from_secs(180);

static SESSION_COUNTS: LazyLock<Arc<Mutex<HashMap<String, usize>>>> =
    LazyLock::new(|| Arc::new(Mutex::new(HashMap::new())));

#[derive(Deserialize)]
struct ClientMessage {
    #[serde(rename = "type")]
    msg_type: String,
    cols: Option<u16>,
    rows: Option<u16>,
}

struct SessionGuard {
    ip: String,
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        let mut counts = SESSION_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = counts.get_mut(&self.ip) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                counts.remove(&self.ip);
            }
        }
    }
}

fn try_acquire_session(ip: &str) -> Result<SessionGuard, Box<Response>> {
    let mut counts = SESSION_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let n = counts.entry(ip.to_string()).or_insert(0);
    if *n >= MAX_SESSIONS_PER_IP {
        return Err(Box::new(
            (StatusCode::TOO_MANY_REQUESTS, "Too many terminal sessions for this client").into_response(),
        ));
    }
    *n += 1;
    Ok(SessionGuard { ip: ip.to_string() })
}

/// WebSocket 握手入口。
pub async fn ws_handler(ws: WebSocketUpgrade, ConnectInfo(addr): ConnectInfo<SocketAddr>) -> impl IntoResponse {
    let ip = addr.ip().to_string();
    match try_acquire_session(&ip) {
        Ok(guard) => ws.on_upgrade(move |socket| handle_terminal(socket, guard)),
        Err(resp) => *resp,
    }
}

async fn handle_terminal(socket: WebSocket, _guard: SessionGuard) {
    tracing::info!("Terminal WebSocket connected");

    let pty_system = native_pty_system();
    let pair = match pty_system.openpty(PtySize { rows: 24, cols: 80, pixel_width: 0, pixel_height: 0 }) {
        Ok(p) => p,
        Err(e) => {
            tracing::error!("Failed to open PTY: {}", e);
            return;
        }
    };

    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
    let mut cmd = CommandBuilder::new(&shell);
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");

    let mut child = match pair.slave.spawn_command(cmd) {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("Failed to spawn shell: {}", e);
            return;
        }
    };

    let master = pair.master;
    let mut reader = match master.try_clone_reader() {
        Ok(r) => r,
        Err(e) => {
            tracing::error!("Failed to clone PTY reader: {}", e);
            let _ = child.kill();
            return;
        }
    };
    let mut writer = match master.take_writer() {
        Ok(w) => w,
        Err(e) => {
            tracing::error!("Failed to take PTY writer: {}", e);
            let _ = child.kill();
            return;
        }
    };

    let (mut ws_tx, mut ws_rx) = socket.split();
    let (pty_tx, mut pty_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(64);

    // PTY 读取线程
    let read_handle = tokio::task::spawn_blocking(move || {
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if pty_tx.blocking_send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    tracing::debug!("PTY read error: {}", e);
                    break;
                }
            }
        }
    });

    // 独立的 WebSocket 写任务：慢客户端只会把队列堵满，不会卡住下面的 select 循环
    // （旧实现直接在循环里 ws_tx.send().await，网络一慢连键盘输入都处理不了）
    let (out_tx, mut out_rx) = tokio::sync::mpsc::channel::<Message>(256);
    let write_task = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            if ws_tx.send(msg).await.is_err() {
                break;
            }
        }
    });

    // 周期性检测 shell 退出；勿用 yield_now()，否则空闲时会忙等占满 CPU
    let mut exit_poll = interval(Duration::from_millis(500));
    exit_poll.set_missed_tick_behavior(MissedTickBehavior::Skip);

    let mut last_client_msg = Instant::now();
    let mut last_drop_warn = Instant::now() - Duration::from_secs(60);

    loop {
        tokio::select! {
            // PTY → WebSocket
            Some(data) = pty_rx.recv() => {
                match out_tx.try_send(Message::Binary(data.into())) {
                    Ok(()) => {}
                    // 客户端消费不过来：丢弃这一块，保证 shell 和输入不被反压冻死
                    Err(TrySendError::Full(_)) => {
                        if last_drop_warn.elapsed() >= Duration::from_secs(10) {
                            tracing::warn!("Terminal output backlog full, dropping output chunk");
                            last_drop_warn = Instant::now();
                        }
                    }
                    Err(TrySendError::Closed(_)) => break,
                }
            }
            // WebSocket → PTY
            msg = ws_rx.next() => {
                match msg {
                    Some(Ok(Message::Binary(data))) => {
                        last_client_msg = Instant::now();
                        if writer.write_all(&data).is_err() {
                            break;
                        }
                        let _ = writer.flush();
                    }
                    Some(Ok(Message::Text(text))) => {
                        last_client_msg = Instant::now();
                        if let Ok(parsed) = serde_json::from_str::<ClientMessage>(&text) {
                            match parsed.msg_type.as_str() {
                                "resize" => {
                                    if let (Some(cols), Some(rows)) = (parsed.cols, parsed.rows) {
                                        let _ = master.resize(PtySize {
                                            rows,
                                            cols,
                                            pixel_width: 0,
                                            pixel_height: 0,
                                        });
                                    }
                                }
                                "ping" => {
                                    let _ = out_tx.try_send(Message::Text(r#"{"type":"pong"}"#.into()));
                                }
                                _ => {}
                            }
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        last_client_msg = Instant::now();
                        let _ = out_tx.try_send(Message::Pong(payload));
                    }
                    Some(Ok(Message::Pong(_))) => {
                        last_client_msg = Instant::now();
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Err(_)) => break,
                }
            }
            // 检测 shell 退出 / 客户端失联
            _ = exit_poll.tick() => {
                if last_client_msg.elapsed() > IDLE_TIMEOUT {
                    tracing::info!("Terminal idle timeout, closing session");
                    break;
                }
                if let Ok(Some(status)) = child.try_wait() {
                    let code = status.exit_code();
                    let exit_msg = serde_json::json!({"type":"exit","code":code}).to_string();
                    let _ = out_tx.try_send(Message::Text(exit_msg.into()));
                    break;
                }
            }
        }
    }

    let _ = child.kill();
    let _ = child.wait();
    // 先丢掉接收端，读取线程可能正卡在 blocking_send 上
    drop(pty_rx);
    drop(out_tx);
    // 给写任务一点时间把 exit 通知发出去，但不能无限等一个已死的客户端
    let _ = tokio::time::timeout(Duration::from_secs(2), write_task).await;
    let _ = tokio::time::timeout(Duration::from_secs(2), read_handle).await;
    tracing::info!("Terminal WebSocket disconnected");
}

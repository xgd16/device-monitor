//! Mihomo API：节点弹窗数据、运行模式/节点切换、订阅更新

use axum::Json;
use serde_json::{Value, json};

use crate::api::{error, success};
use crate::collector;

/// `GET /api/mihomo/options` — 面板节点弹窗：当前模式、顶层策略组与全部可选成员。
pub async fn get_options() -> Json<Value> {
    match tokio::task::spawn_blocking(collector::mihomo::options).await {
        Ok(Ok(data)) => success(data),
        Ok(Err(e)) => error(&format!("读取 mihomo 节点失败: {e}")),
        Err(e) => error(&format!("读取 mihomo 节点失败: {e}")),
    }
}

/// `POST /api/mihomo/mode` — 切换运行模式，body `{ "mode": "rule|global|direct" }`。
pub async fn set_mode(Json(body): Json<Value>) -> Json<Value> {
    let Some(mode) = body.get("mode").and_then(Value::as_str).map(str::to_string) else {
        return error("缺少 mode");
    };
    match tokio::task::spawn_blocking(move || collector::mihomo::set_mode(&mode)).await {
        Ok(Ok(())) => success(json!({ "ok": true })),
        Ok(Err(e)) => error(&format!("切换模式失败: {e}")),
        Err(e) => error(&format!("切换模式失败: {e}")),
    }
}

/// `POST /api/mihomo/delay` — 测试当前顶层策略组的全部节点，返回带最新延迟的 options。
pub async fn test_delay() -> Json<Value> {
    match tokio::task::spawn_blocking(collector::mihomo::test_delay).await {
        Ok(Ok(data)) => success(data),
        Ok(Err(e)) => error(&format!("测试延迟失败: {e}")),
        Err(e) => error(&format!("测试延迟失败: {e}")),
    }
}

/// `POST /api/mihomo/select` — 在策略组里选节点，body `{ "group": "...", "name": "..." }`。
pub async fn select_node(Json(body): Json<Value>) -> Json<Value> {
    let group = body.get("group").and_then(Value::as_str).unwrap_or("").trim().to_string();
    let name = body.get("name").and_then(Value::as_str).unwrap_or("").trim().to_string();
    if group.is_empty() || name.is_empty() {
        return error("缺少 group / name");
    }
    match tokio::task::spawn_blocking(move || collector::mihomo::select_proxy(&group, &name)).await {
        Ok(Ok(())) => success(json!({ "ok": true })),
        Ok(Err(e)) => error(&format!("切换节点失败: {e}")),
        Err(e) => error(&format!("切换节点失败: {e}")),
    }
}

pub async fn update_subscription() -> Json<Value> {
    let script =
        std::env::var("MIHOMO_FETCH_SUB_SCRIPT").unwrap_or_else(|_| "/home/user/code/fetch_sub.py".to_string());

    let output = std::process::Command::new("python3").arg(&script).output();

    match output {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            if out.status.success() {
                success(json!({
                    "ok": true,
                    "output": stdout.trim(),
                    "last_update": collector::mihomo::subscription_last_update(),
                }))
            } else {
                let msg = if stderr.is_empty() {
                    stdout.trim().to_string()
                } else {
                    format!("{}\n{}", stdout.trim(), stderr.trim())
                };
                error(&format!("订阅更新失败: {}", msg))
            }
        }
        Err(e) => error(&format!("无法执行 {}: {}", script, e)),
    }
}

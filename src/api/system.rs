//! 系统概览 API
//!
//! - `GET /api/system/overview` — 实时采集并返回完整 SystemOverview
//! - `GET/POST /api/system/refresh` — 界面刷新间隔（秒），即采集心跳，
//!   WebSocket 推送与 DRM 物理屏重绘随之变化
//! - `GET/POST /api/system/rotation` — DRM 屏横向朝向（面板竖装，横放有两个朝向），
//!   真机上也可以双击音量上加翻转
//! - `POST /api/system/power` — 重启 / 关机（面板设置页二次确认后调用）

use super::{error, success};
use crate::AppState;
use axum::Json;
use axum::extract::State;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};

/// 电源操作互斥：请求已下发后拒绝重复调用，避免 systemd 同时收到 reboot/poweroff。
static POWER_PENDING: AtomicBool = AtomicBool::new(false);

/// 返回后台采集任务维护的最新系统概览，避免每次 HTTP 请求重复采集。
pub async fn overview(State(state): State<AppState>) -> Json<Value> {
    let data = state.latest.borrow().clone();
    success(data)
}

/// 当前界面刷新间隔与可选项。
pub async fn get_refresh(State(state): State<AppState>) -> Json<Value> {
    success(json!({
        "refresh_secs": state.refresh_secs.load(Ordering::Relaxed),
        "choices": device_monitor_settings::REFRESH_CHOICES,
    }))
}

/// `GET /api/system/info` — 静态系统信息（面板「设置 → 系统」展示）。
///
/// 这些值在内核/发行版不变时不会变，面板只在启动后拉一次。
pub async fn info() -> Json<Value> {
    let (os_name, os_version, os_pretty) = read_os_release();
    success(json!({
        "os_name": os_name,
        "os_version": os_version,
        "os_pretty": os_pretty,
        "kernel": read_trim("/proc/sys/kernel/osrelease"),
        "arch": std::env::consts::ARCH,
        "model": device_model(),
        "hostname": read_trim("/proc/sys/kernel/hostname"),
    }))
}

fn read_trim(path: &str) -> String {
    std::fs::read_to_string(path).map(|s| s.trim().to_string()).unwrap_or_default()
}

/// 解析 `/etc/os-release`：优先 `PRETTY_NAME`，缺失时用 `NAME` + `VERSION_ID` 拼。
fn read_os_release() -> (String, String, String) {
    parse_os_release(&std::fs::read_to_string("/etc/os-release").unwrap_or_default())
}

fn parse_os_release(text: &str) -> (String, String, String) {
    let (mut name, mut version, mut pretty) = (String::new(), String::new(), String::new());
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim().trim_matches('"').trim();
        if value.is_empty() {
            continue;
        }
        match key.trim() {
            "NAME" => name = value.to_string(),
            "VERSION_ID" => version = value.to_string(),
            "PRETTY_NAME" => pretty = value.to_string(),
            _ => {}
        }
    }
    if pretty.is_empty() {
        pretty = match (name.is_empty(), version.is_empty()) {
            (false, false) => format!("{name} {version}"),
            (false, true) => name.clone(),
            _ => "未知系统".to_string(),
        };
    }
    (name, version, pretty)
}

/// 设备型号：高通平台在 DT `/model` 里，末尾带 NUL 填充；x86 退回 DMI。
fn device_model() -> String {
    for path in ["/sys/firmware/devicetree/base/model", "/proc/device-tree/model"] {
        if let Ok(raw) = std::fs::read(path) {
            let s = String::from_utf8_lossy(&raw);
            let s = s.trim_matches(|c: char| c == '\0' || c.is_whitespace());
            if !s.is_empty() {
                return s.to_string();
            }
        }
    }
    read_trim("/sys/class/dmi/id/product_name")
}

/// 设置界面刷新间隔（秒）。立即生效于采集心跳，进而驱动 WS 推送与 DRM 屏重绘；
/// 持久化到 SQLite settings 表（key = ui.refresh_secs），重启保留。
pub async fn set_refresh(State(state): State<AppState>, Json(body): Json<Value>) -> Json<Value> {
    let Some(secs) = body.get("secs").and_then(|v| v.as_u64()) else {
        return error("缺少 secs（整数秒）");
    };
    if !device_monitor_settings::REFRESH_CHOICES.contains(&secs) {
        return error(&format!("刷新间隔仅支持 {:?} 秒", device_monitor_settings::REFRESH_CHOICES));
    }

    state.refresh_secs.store(secs, Ordering::Relaxed);
    if let Err(e) = device_monitor_settings::global().set_refresh_secs(secs) {
        // 设置已即时生效，落盘失败只影响重启后的恢复
        tracing::warn!("保存刷新间隔失败: {e}");
    }
    tracing::info!("界面刷新间隔改为 {secs} 秒");
    success(json!({ "refresh_secs": secs }))
}

/// 物理屏当前朝向（供 Web 端展示；实际渲染由启动器/面板读取 settings 表生效）。
pub async fn get_rotation() -> Json<Value> {
    success(json!({
        "rot270": crate::collector::hotkeys::rot270(),
        "rotation": if crate::collector::hotkeys::rot270() { "rot270" } else { "rot90" },
        "choices": device_monitor_settings::ROTATION_CHOICES,
    }))
}

/// 设置物理屏朝向。与双击音量上走同一条状态与落盘路径（settings 表 display.rotation），
/// 由启动器在拉起面板时生效（面板重启后按新朝向渲染）。
pub async fn set_rotation(Json(body): Json<Value>) -> Json<Value> {
    let Some(rot) = body.get("rotation").and_then(|v| v.as_str()) else {
        return error("缺少 rotation（rot90 / rot270）");
    };
    if !device_monitor_settings::ROTATION_CHOICES.contains(&rot) {
        return error(&format!("朝向仅支持 {:?}", device_monitor_settings::ROTATION_CHOICES));
    }
    let rot270 = rot == "rot270";
    crate::collector::hotkeys::set_rot270(rot270);
    if let Err(e) = device_monitor_settings::global().set_rotation(rot) {
        tracing::warn!("保存屏幕朝向失败: {e}");
    }
    tracing::info!("屏幕朝向改为 {rot}（来源：API）");
    success(json!({ "rotation": rot }))
}

/// `POST /api/system/power` — 重启 / 关机。
///
/// 只接受 `reboot` / `poweroff`；延迟 1.5 秒再交给 systemd，让 HTTP 响应和
/// 面板的「正在重启…」提示先到达，再用 `--no-block` 立即返回，不阻塞关机流程。
pub async fn power_control(Json(body): Json<Value>) -> Json<Value> {
    let Some(action) = body.get("action").and_then(|v| v.as_str()) else {
        return error("缺少 action（reboot / poweroff）");
    };
    if action != "reboot" && action != "poweroff" {
        return error("action 仅支持 reboot / poweroff");
    }
    if POWER_PENDING.swap(true, Ordering::SeqCst) {
        return error("已有电源操作在执行");
    }

    tracing::warn!("收到电源操作：{action}（1.5s 后执行 systemctl --no-block {action}）");
    let action_for_thread = action.to_string();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(1500));
        let status = std::process::Command::new("systemctl").args(["--no-block", action_for_thread.as_str()]).status();
        match status {
            Ok(s) if s.success() => {
                tracing::warn!("systemctl --no-block {action_for_thread} 已下发");
            }
            Ok(s) => {
                tracing::error!("systemctl --no-block {action_for_thread} 退出码 {s}");
                POWER_PENDING.store(false, Ordering::SeqCst);
            }
            Err(e) => {
                tracing::error!("systemctl --no-block {action_for_thread} 执行失败: {e}");
                POWER_PENDING.store(false, Ordering::SeqCst);
            }
        }
    });

    success(json!({ "action": action, "scheduled_in_ms": 1500 }))
}

#[cfg(test)]
mod tests {
    use super::parse_os_release;

    #[test]
    fn os_release_prefers_pretty_name() {
        let text = "NAME=\"Ubuntu\"\nVERSION_ID=\"26.04\"\nPRETTY_NAME=\"Ubuntu 26.04 LTS\"\n";
        assert_eq!(
            parse_os_release(text),
            ("Ubuntu".into(), "26.04".into(), "Ubuntu 26.04 LTS".into())
        );
    }

    #[test]
    fn os_release_falls_back_to_name_and_version() {
        let text = "NAME=Debian\nVERSION_ID=\"13\"\n";
        assert_eq!(parse_os_release(text), ("Debian".into(), "13".into(), "Debian 13".into()));
        assert_eq!(parse_os_release("NAME=Alpine\n").2, "Alpine");
        assert_eq!(parse_os_release("").2, "未知系统");
    }

    #[test]
    fn os_release_ignores_garbage_and_empty_values() {
        let text = "# comment\nBROKEN\nPRETTY_NAME=\nNAME=\"Arch Linux\"\n";
        assert_eq!(parse_os_release(text).2, "Arch Linux");
    }
}

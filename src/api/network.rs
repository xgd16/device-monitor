//! 网络信息 API
//!
//! - `GET /api/network` — 网卡列表
//! - `GET /api/network/wifi` — WiFi 连接详情
//! - `GET /api/network/wifi/scan` — 主动扫描周边 WiFi（面板 WiFi 操作页按需调用）
//! - `POST /api/network/wifi/connect` — 连接 WiFi（密码留空时优先用已保存配置）
//! - `POST /api/network/wifi/disconnect` — 断开当前 WiFi
//! - `POST /api/network/wifi/forget` — 忘记（删除）已保存 WiFi 配置（`{ "ssid": "..." }`）
//! - `GET /api/network/bluetooth` — 蓝牙适配器信息与已知设备
//! - `POST /api/network/bluetooth` — 蓝牙开关（`{ "enabled": true|false }`）
//! - `GET /api/network/bluetooth/scan` — 扫描附近蓝牙设备（约 8 秒）
//! - `POST /api/network/bluetooth/pair|connect|disconnect|remove` — 设备配对/连接/断开/忘记
//! - `GET /api/network/gps` — GPS 开关与定位状态（perseus-gps + gpsd TPV）
//! - `POST /api/network/gps` — GPS 开关（`{ "enabled": true|false }`）
//! - `GET /api/network/hotspot` — 热点状态（perseus-hotspot + hostapd.conf + dnsmasq 租约）
//! - `POST /api/network/hotspot` — 热点开关（`{ "enabled": true|false }`）

use super::{error, success};
use crate::collector;
use axum::Json;
use serde::Deserialize;
use serde_json::Value;

pub async fn network_info() -> Json<Value> {
    let data = collector::network::collect_interfaces();
    success(data)
}

pub async fn wifi_info() -> Json<Value> {
    let data = collector::network::get_wifi_info();
    success(data)
}

/// `GET /api/network/wifi/scan` — 主动扫描周边 WiFi。
///
/// 会触发一次真实射频扫描（实测约 3s），因此只在面板打开 WiFi 操作页时调用；
/// nmcli 是阻塞命令，放到 blocking 线程池，避免占住 tokio 工作线程。
pub async fn wifi_scan() -> Json<Value> {
    match tokio::task::spawn_blocking(collector::network::scan_wifi_networks).await {
        Ok(Ok(list)) => success(list),
        Ok(Err(e)) => error(&e),
        Err(e) => error(&format!("扫描任务异常: {e}")),
    }
}

#[derive(Deserialize)]
pub struct WifiConnectParams {
    pub ssid: String,
    /// WPA/WPA2/WPA3 密码；留空表示尝试已保存配置或开放网络
    #[serde(default)]
    pub password: String,
}

/// `POST /api/network/wifi/connect` — 连接指定 SSID。
///
/// `nmcli` 激活可能等待 DHCP 数十秒，同样放 blocking 线程；面板侧 HTTP 超时按 60s 设置。
pub async fn wifi_connect(Json(p): Json<WifiConnectParams>) -> Json<Value> {
    let ssid = p.ssid;
    let call_ssid = ssid.clone();
    let password = p.password;
    let result = tokio::task::spawn_blocking(move || collector::network::connect_wifi(&call_ssid, &password)).await;
    match result {
        Ok(Ok(msg)) => success(serde_json::json!({ "message": msg, "ssid": ssid })),
        Ok(Err(e)) => error(&e),
        Err(e) => error(&format!("连接任务异常: {e}")),
    }
}

pub async fn bluetooth_info() -> Json<Value> {
    let data = collector::network::get_bluetooth_info();
    success(data)
}

#[derive(Deserialize)]
pub struct BluetoothPowerParams {
    pub enabled: bool,
}

/// `POST /api/network/bluetooth` — 开关蓝牙。
///
/// 优先走 BlueZ（`bluetoothctl power`）；本机当前 BlueZ 未接管 hci0，会自动退回
/// `hciconfig down/up` + `rfkill`（见 collector::network::set_bluetooth_power）。
pub async fn bluetooth_power(Json(p): Json<BluetoothPowerParams>) -> Json<Value> {
    let enabled = p.enabled;
    match tokio::task::spawn_blocking(move || collector::network::set_bluetooth_power(enabled)).await {
        Ok(Ok(())) => success(serde_json::json!({ "enabled": enabled })),
        Ok(Err(e)) => error(&e),
        Err(e) => error(&format!("蓝牙切换任务异常: {e}")),
    }
}

/// `GET /api/network/gps` — GPS 开关与定位状态。
///
/// 开启时顺带读 gpsd 最近一条 TPV（`gpspipe -w -n 4`，亚秒级）；关闭时只查服务状态。
/// gpspipe 是阻塞调用，放 blocking 线程，避免占住 tokio 工作线程。
pub async fn gps_info() -> Json<Value> {
    match tokio::task::spawn_blocking(collector::network::get_gps_info).await {
        Ok(info) => success(info),
        Err(e) => error(&format!("GPS 状态任务异常: {e}")),
    }
}

#[derive(Deserialize)]
pub struct GpsPowerParams {
    pub enabled: bool,
}

/// `POST /api/network/gps` — 开关 GPS 栈（`perseus-gps on|off`）。
///
/// 启动要按序拉起 lhd → glgps → gpsd（约 2s），面板侧 HTTP 超时按 25s 设置。
pub async fn gps_power(Json(p): Json<GpsPowerParams>) -> Json<Value> {
    let enabled = p.enabled;
    match tokio::task::spawn_blocking(move || collector::network::set_gps_enabled(enabled)).await {
        Ok(Ok(())) => success(serde_json::json!({ "enabled": enabled })),
        Ok(Err(e)) => error(&e),
        Err(e) => error(&format!("GPS 切换任务异常: {e}")),
    }
}

/// `GET /api/network/hotspot` — 热点状态（perseus-hotspot.service + hostapd.conf + 租约）。
pub async fn hotspot_info() -> Json<Value> {
    match tokio::task::spawn_blocking(collector::hotspot::get_hotspot_info).await {
        Ok(info) => success(info),
        Err(e) => error(&format!("热点状态任务异常: {e}")),
    }
}

#[derive(Deserialize)]
pub struct HotspotPowerParams {
    pub enabled: bool,
}

/// `POST /api/network/hotspot` — 开关热点（enable/start 或 disable --now）。
///
/// 开启前预检上游 `wlan0` 已连接且信道 149；关闭会等待脚本清理 ap0/nft/策略路由。
pub async fn hotspot_power(Json(p): Json<HotspotPowerParams>) -> Json<Value> {
    let enabled = p.enabled;
    match tokio::task::spawn_blocking(move || collector::hotspot::set_hotspot_enabled(enabled)).await {
        Ok(Ok(())) => success(serde_json::json!({ "enabled": enabled })),
        Ok(Err(e)) => error(&e),
        Err(e) => error(&format!("热点切换任务异常: {e}")),
    }
}

/// `POST /api/network/wifi/disconnect` — 断开当前 wlan0 连接。
pub async fn wifi_disconnect() -> Json<Value> {
    match tokio::task::spawn_blocking(collector::network::disconnect_wifi).await {
        Ok(Ok(msg)) => success(serde_json::json!({ "message": msg })),
        Ok(Err(e)) => error(&e),
        Err(e) => error(&format!("断开任务异常: {e}")),
    }
}

#[derive(Deserialize)]
pub struct WifiForgetParams {
    pub ssid: String,
}

/// `POST /api/network/wifi/forget` — 删除该 SSID 的所有 NetworkManager 配置。
pub async fn wifi_forget(Json(p): Json<WifiForgetParams>) -> Json<Value> {
    let ssid = p.ssid;
    let call = ssid.clone();
    match tokio::task::spawn_blocking(move || collector::network::forget_wifi(&call)).await {
        Ok(Ok(msg)) => success(serde_json::json!({ "message": msg, "ssid": ssid })),
        Ok(Err(e)) => error(&e),
        Err(e) => error(&format!("忘记网络任务异常: {e}")),
    }
}

/// `GET /api/network/bluetooth/scan` — 扫描约 8 秒并返回最新设备列表。
pub async fn bluetooth_scan() -> Json<Value> {
    match tokio::task::spawn_blocking(collector::network::scan_bluetooth).await {
        Ok(Ok(info)) => success(info),
        Ok(Err(e)) => error(&e),
        Err(e) => error(&format!("蓝牙扫描任务异常: {e}")),
    }
}

#[derive(Deserialize)]
pub struct BluetoothAddressParams {
    pub address: String,
}

/// `POST /api/network/bluetooth/pair` — 配对并 trust。
pub async fn bluetooth_pair(Json(p): Json<BluetoothAddressParams>) -> Json<Value> {
    let addr = p.address;
    let call = addr.clone();
    match tokio::task::spawn_blocking(move || collector::network::pair_bluetooth(&call)).await {
        Ok(Ok(msg)) => success(serde_json::json!({ "message": msg, "address": addr })),
        Ok(Err(e)) => error(&e),
        Err(e) => error(&format!("蓝牙配对任务异常: {e}")),
    }
}

/// `POST /api/network/bluetooth/connect` — 连接设备。
pub async fn bluetooth_connect(Json(p): Json<BluetoothAddressParams>) -> Json<Value> {
    let addr = p.address;
    let call = addr.clone();
    match tokio::task::spawn_blocking(move || collector::network::connect_bluetooth(&call)).await {
        Ok(Ok(msg)) => success(serde_json::json!({ "message": msg, "address": addr })),
        Ok(Err(e)) => error(&e),
        Err(e) => error(&format!("蓝牙连接任务异常: {e}")),
    }
}

/// `POST /api/network/bluetooth/disconnect` — 断开设备。
pub async fn bluetooth_disconnect(Json(p): Json<BluetoothAddressParams>) -> Json<Value> {
    let addr = p.address;
    let call = addr.clone();
    match tokio::task::spawn_blocking(move || collector::network::disconnect_bluetooth(&call)).await {
        Ok(Ok(msg)) => success(serde_json::json!({ "message": msg, "address": addr })),
        Ok(Err(e)) => error(&e),
        Err(e) => error(&format!("蓝牙断开任务异常: {e}")),
    }
}

/// `POST /api/network/bluetooth/remove` — 忘记设备。
pub async fn bluetooth_remove(Json(p): Json<BluetoothAddressParams>) -> Json<Value> {
    let addr = p.address;
    let call = addr.clone();
    match tokio::task::spawn_blocking(move || collector::network::remove_bluetooth(&call)).await {
        Ok(Ok(msg)) => success(serde_json::json!({ "message": msg, "address": addr })),
        Ok(Err(e)) => error(&e),
        Err(e) => error(&format!("蓝牙忘记任务异常: {e}")),
    }
}

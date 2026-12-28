//! 系统指标采集模块
//!
//! 从 Linux `/proc`、`/sys` 等接口读取 CPU、内存、温度、电池、网络等数据，
//! 聚合为 `SystemOverview` 供 API、WebSocket、TUI 和告警引擎使用。

pub mod battery;
pub mod charge;
pub mod cpu;
pub mod disk;
pub mod hardware;
pub mod hotspot;
pub mod memory;
pub mod mihomo;
pub mod network;
pub mod power_key;
pub mod process;
pub mod thermal;
pub mod xtokenhub;

use serde::{Deserialize, Serialize};

/// 系统概览快照，所有子系统的聚合数据结构。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SystemOverview {
    pub cpu: CpuInfo,
    pub memory: MemoryInfo,
    pub thermal: Vec<ThermalZone>,
    pub battery: BatteryInfo,
    pub network: Vec<NetworkInterface>,
    /// Mihomo / Clash Meta 代理状态。
    #[serde(default)]
    pub mihomo: MihomoInfo,
    /// XTokenHub LLM 网关运行统计。
    #[serde(default)]
    pub xtokenhub: XTokenHubInfo,
    /// 系统运行时间（秒），来自 `/proc/uptime`
    pub uptime: f64,
    /// 1/5/15 分钟平均负载，来自 `/proc/loadavg`
    pub load_avg: [f64; 3],
    /// 当前进程总数（`/proc` 下数字目录数）
    pub process_count: usize,
    /// 采集时刻 Unix 时间戳（秒）
    pub timestamp: i64,
}

/// Mihomo / Clash Meta 当前连接状态。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MihomoInfo {
    pub available: bool,
    pub controller: String,
    pub version: String,
    pub mode: String,
    pub tun_enabled: bool,
    /// 规则实际使用的顶层策略组（如 `Proxy`；全局模式下为 `GLOBAL`）。
    #[serde(default)]
    pub root_group: String,
    /// 做出当前选择的那一层策略组（直接选节点时即顶层组；自动选择/故障转移时为子组）。
    pub active_group: String,
    /// 当前选择方式：`manual` / `auto` / `fallback` / `load-balance` / `direct`。
    #[serde(default)]
    pub selection: String,
    /// 选择方式展示文案：手动选择 / 自动选择 / 故障转移 / 负载均衡 / 直连。
    #[serde(default)]
    pub selection_label: String,
    pub active_proxy: String,
    pub proxy_chain: Vec<String>,
    pub connection_count: usize,
    pub upload_total: u64,
    pub download_total: u64,
    /// 上次订阅更新时间（Unix 秒），来自 `/etc/mihomo/.last_subscription_update`
    pub subscription_last_update: i64,
    pub error: String,
}

/// CPU 总体与各核心信息。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CpuInfo {
    /// 总体 CPU 使用率（%，两次采样差分计算）
    pub overall_usage: f32,
    /// 在线核心的使用率（排除离线核心）
    #[serde(default)]
    pub online_usage: f32,
    /// 在线核心数量
    #[serde(default)]
    pub online_cores: u32,
    /// 等效繁忙核心数 = online_usage/100 × online_cores。
    /// 这是与在线核数无关的绝对负载：同一份工作量，无论 4 核还是 8 核在线
    /// 都得到同一个值，因此适合作为大核升降档的判据。
    #[serde(default)]
    pub busy_cores: f32,
    pub cores: Vec<CpuCore>,
}

/// 单个 CPU 核心的状态。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CpuCore {
    pub id: usize,
    /// 该核心使用率（%）
    pub usage: f32,
    /// 当前频率（MHz）
    pub frequency_mhz: u64,
}

/// 内存与 Swap 使用情况。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryInfo {
    pub total_mb: u64,
    pub used_mb: u64,
    pub free_mb: u64,
    pub available_mb: u64,
    pub swap_total_mb: u64,
    pub swap_used_mb: u64,
    pub usage_percent: f64,
}

/// 温度传感器区域（`/sys/class/thermal/thermal_zoneN`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThermalZone {
    pub id: usize,
    pub name: String,
    pub temp_celsius: f64,
}

/// 电池状态（高通平台 power_supply 节点）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatteryInfo {
    pub capacity: u8,
    /// `Charging` / `Supplement`（电池补压）/ `Full` / `Not charging` / `Discharging`
    pub status: String,
    /// 充电来源三态：`wired`（USB）/ `wireless` / `none`，USB 优先
    #[serde(default)]
    pub charge_source: String,
    /// 充电来源展示文案：`USB 充电` / `无线充电` / `未充电`
    #[serde(default)]
    pub charge_label: String,
    pub voltage_v: f64,
    pub current_ma: f64,
    /// 当前功率（W），电压 × |电流|；充电/放电方向由 status 区分
    #[serde(default)]
    pub power_w: f64,
    pub temp_celsius: f64,
    /// 放电: 剩余可用分钟(正数)；充电: 距充满分钟(负数)；未知: 0
    pub time_left_min: i64,
    /// 学习到的实际上限 SOC（老化电池可能低于 100）
    #[serde(default = "default_battery_hundred")]
    pub effective_max_pct: u8,
    /// 相对实际上限映射后的显示电量（0-100，用于进度条）
    #[serde(default = "default_battery_hundred")]
    pub display_capacity_pct: u8,
    /// 实际上限明显低于 100%
    #[serde(default)]
    pub is_degraded: bool,
    /// 已到达实际上限（接入电源且充电停滞）
    #[serde(default)]
    pub at_charge_limit: bool,
    /// 学到的实际满容量（mAh）；0 = 还没量出来（放电积分推算）
    #[serde(default)]
    pub capacity_mah: f64,
    /// 相对设计容量的健康度（%）；0 = 未知
    #[serde(default)]
    pub health_percent: f64,
}

fn default_battery_hundred() -> u8 {
    100
}

/// 网络接口信息。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkInterface {
    pub name: String,
    pub is_up: bool,
    pub ip_addresses: Vec<String>,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub rx_packets: u64,
    pub tx_packets: u64,
}

/// XTokenHub 服务状态。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct XTokenHubInfo {
    pub available: bool,
    pub status: String,
    pub error: String,
}

/// 进程摘要信息。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessInfo {
    pub pid: i32,
    pub name: String,
    pub status: String,
    pub cpu_usage: f32,
    pub memory_mb: u64,
    pub ppid: i32,
    pub threads: u64,
}

/// WiFi 连接信息（通过 `iw dev wlan0 link` 获取）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WifiInfo {
    pub connected: bool,
    pub ssid: String,
    pub signal_dbm: i32,
    pub frequency_mhz: u64,
    pub channel: u32,
    pub band: String,
    pub bitrate: String,
    pub bssid: String,
}

/// WiFi 扫描结果（`nmcli dev wifi list` 按 SSID 去重后的一行）。
///
/// 只在面板打开 WiFi 操作页时按需扫描：`--rescan yes` 会触发真实射频扫描，
/// 常驻轮询既费电也会干扰当前连接的吞吐。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WifiNetwork {
    pub ssid: String,
    pub bssid: String,
    /// nmcli SIGNAL：0–100 的信号百分比（不是 dBm）
    pub signal: i32,
    /// nmcli SECURITY 原文（如 "WPA2 WPA3"）；空串 = 开放网络
    pub security: String,
    pub secure: bool,
    pub frequency_mhz: u64,
    pub channel: u32,
    pub band: String,
    /// 当前是否正连接这个 SSID
    pub in_use: bool,
    /// 本机是否已有该 SSID 的已保存配置
    pub saved: bool,
}

/// 蓝牙适配器信息。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BluetoothInfo {
    pub powered: bool,
    /// 正在扫描（BlueZ Discovering 状态）
    pub discovering: bool,
    pub address: String,
    pub name: String,
    pub devices: Vec<BluetoothDevice>,
}

/// 已知/已配对/已连接的蓝牙设备。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BluetoothDevice {
    pub address: String,
    pub name: String,
    pub paired: bool,
    pub connected: bool,
    pub trusted: bool,
    /// 最近一次扫描到的信号强度（dBm）；0 = 未知
    pub rssi: i32,
}

/// GNSS / GPS 状态（perseus-gps 栈 + gpsd TPV）。
///
/// `enabled` 是 `perseus-gps.service` 是否在跑（芯片供电与定位引擎），
/// 其余定位字段来自 gpsd 最近一条 TPV；未开启或没有设备时保持默认值。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct GpsInfo {
    pub enabled: bool,
    /// gpsd 服务（含 socket activation）是否在跑
    pub gpsd: bool,
    /// TPV mode：0=未知 1=无定位 2=2D 3=3D
    pub mode: i32,
    pub lat: f64,
    pub lon: f64,
    pub alt: f64,
    /// 经度方向误差（米）
    pub epx: f64,
    /// 纬度方向误差（米）
    pub epy: f64,
    /// 地面速度（m/s）
    pub speed: f64,
}

/// 热点（perseus-hotspot）客户端租约。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct HotspotClient {
    pub ip: String,
    pub mac: String,
    pub hostname: String,
}

/// 热点（perseus-hotspot 服务）状态。
///
/// `enabled` 是开机自启（`systemctl is-enabled`），`active` 是当前是否在广播
/// （服务 active 且 `ap0` 接口存在）；`state` 为 `systemctl is-active` 原文。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct HotspotInfo {
    pub enabled: bool,
    pub active: bool,
    pub state: String,
    /// hostapd.conf 的 ssid / wpa_passphrase / channel
    pub ssid: String,
    pub password: String,
    pub channel: String,
    pub iface: String,
    pub ip: String,
    /// 当前 DHCP 租约（dnsmasq.leases）
    pub clients: Vec<HotspotClient>,
    /// 不可用 / 启动失败时的原因提示（空 = 正常）
    pub hint: String,
}

/// 采集完整系统概览，聚合各子模块采集结果。
pub fn collect_system_overview() -> SystemOverview {
    SystemOverview {
        cpu: cpu::collect(),
        memory: memory::collect(),
        thermal: thermal::collect(),
        battery: battery::collect(),
        network: network::collect_interfaces(),
        mihomo: mihomo::collect(),
        xtokenhub: xtokenhub::collect(),
        uptime: read_uptime(),
        load_avg: read_load_avg(),
        process_count: process::count_processes(),
        timestamp: chrono::Utc::now().timestamp(),
    }
}

/// 读取系统运行时间（秒）。
fn read_uptime() -> f64 {
    std::fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|s| s.split_whitespace().next()?.parse::<f64>().ok())
        .unwrap_or(0.0)
}

/// 读取 1/5/15 分钟负载均值。
fn read_load_avg() -> [f64; 3] {
    std::fs::read_to_string("/proc/loadavg")
        .ok()
        .map(|s| {
            let parts: Vec<&str> = s.split_whitespace().collect();
            [
                parts.first().and_then(|v| v.parse().ok()).unwrap_or(0.0),
                parts.get(1).and_then(|v| v.parse().ok()).unwrap_or(0.0),
                parts.get(2).and_then(|v| v.parse().ok()).unwrap_or(0.0),
            ]
        })
        .unwrap_or([0.0; 3])
}

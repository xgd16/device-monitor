//! 硬件控制模块
//!
//! 通过 sysfs 节点控制设备硬件：
//! - 手电筒 LED（white/yellow）、前置闪光灯（front-flash）、状态灯（white:status）
//! - 屏幕亮度与背光开关
//! - 振动马达（调用外部 `vibrate` 命令或 ioctl）
//! - 充电电流上限、GPU 频率上限、WiFi 省电模式
//!
//! 路径针对高通平台定制（backlight: ae94000.dsi.0）。

use super::charge::{self, ChargeSource};
use serde::{Deserialize, Serialize};
use std::fs;
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

/// 硬件当前状态快照。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HardwareState {
    pub flashlight: FlashlightState,
    pub front_flash: FrontFlashState,
    pub status_led: StatusLedState,
    pub cpu_status_led_link: CpuStatusLedLinkState,
    pub brightness: BrightnessState,
    pub screen_on: bool,
    pub vibrating: bool,
    pub charging: ChargingState,
    pub gpu: GpuState,
    pub wifi_power_save: WifiPowerSaveState,
    pub speaker: SpeakerState,
}

/// 手电筒双 LED 状态。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlashlightState {
    pub white_on: bool,
    pub white_brightness: u32,
    pub yellow_on: bool,
    pub yellow_brightness: u32,
    pub max_brightness: u32,
}

/// 前置闪光灯（front-flash）状态。
///
/// - 常亮/手电筒：`brightness`（0–max_brightness）
/// - 单次闪光：`flash_brightness` + `flash_timeout`（µs）+ `flash_strobe=1`
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrontFlashState {
    pub available: bool,
    pub torch_on: bool,
    pub torch_brightness: u32,
    pub max_torch_brightness: u32,
    /// 闪光亮度（sysfs 原值，0–`max_flash_brightness`）
    pub flash_brightness: u32,
    pub max_flash_brightness: u32,
    /// 闪光持续时间（毫秒）
    pub flash_timeout_ms: u32,
    pub max_flash_timeout_ms: u32,
}

/// 屏幕背光亮度。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrightnessState {
    pub current: u32,
    pub max: u32,
    pub percent: u32,
}

/// 通知/状态 LED（white:status）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusLedState {
    pub on: bool,
    pub brightness: u32,
    pub max_brightness: u32,
    pub percent: u32,
}

/// CPU 使用率与状态 LED 亮度联动。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CpuStatusLedLinkState {
    pub enabled: bool,
    /// 低于该 CPU 使用率时不亮灯
    pub threshold_pct: u32,
    /// 联动模式下当前目标亮度（0-100%）
    pub link_brightness_pct: u32,
    /// 平滑后的 CPU 使用率（供 UI 展示）
    pub smoothed_cpu_pct: f64,
}

/// 充电电流限制（pmi8998-charger current_max，单位 µA）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChargingState {
    pub current_max_ua: u32,
    /// 用户请求的目标限流；驱动可能因 AICL/协议协商把实际值压低。
    pub target_current_max_ua: u32,
    pub current_now_ua: i32,
    pub voltage_now_uv: u32,
    pub power_w: f64,
    /// pmi8998 USB 输入是否在线（**只代表 USB**，无线充电时为 false）
    pub charger_online: bool,
    /// 充电器协议类型（SDP / DCP / CDP / Unknown 等）
    pub usb_type: String,
    /// 充电来源：`wired`（USB）/ `wireless` / `none`，USB 优先
    pub charge_source: String,
    /// 充电来源展示文案：`USB 充电` / `无线充电` / `未充电`
    #[serde(default)]
    pub charge_label: String,
    /// 无线充电中（idt present && online，1s 轮询 + 连续 2 次 debounce）
    #[serde(default)]
    pub wireless_charging: bool,
    /// 有线充电最大输入电流（µA，18W@5V）
    pub wired_max_ua: u32,
    /// 无线充电最大输入电流（µA，10W@5V）
    pub wireless_max_ua: u32,
    /// 充电模式：`normal` 正常充电，`power_only` 仅供电不充电
    pub charge_mode: String,
    /// 充电器侧实测电压（µV，未接充电器为 0）
    #[serde(default)]
    pub charger_voltage_uv: u32,
    /// 充电器侧实测电流（µA，未接充电器为 0）
    #[serde(default)]
    pub charger_current_ua: i32,
    /// 电池侧电压（µV）
    #[serde(default)]
    pub battery_voltage_uv: u32,
    /// 电池侧电流（µA，放电为负）
    #[serde(default)]
    pub battery_current_ua: i32,
    /// 协商到的充电协议（usb_type 当前项）：SDP / DCP / CDP / Unknown
    #[serde(default)]
    pub usb_type_now: String,
    /// HVDCP/QC 快充标识（QC 2.0 / QC 3.0），非快充为空
    #[serde(default)]
    pub qc_label: String,
    /// 屏上直接可用的协议标签：PD 3.0 · 9V/2A / QC 3.0 / DCP / SDP / CDP / 识别中 / 未连接
    #[serde(default)]
    pub protocol_label: String,
    /// Type-C partner 声明支持 USB Power Delivery
    #[serde(default)]
    pub pd_supported: bool,
    /// USB PD 规范版本（如 "3.0"）
    #[serde(default)]
    pub pd_version: String,
    /// 当前 PD 合约电压（µV；未进入 PD 合约为 0）
    #[serde(default)]
    pub pd_voltage_uv: u32,
    /// 当前 PD 合约电流上限（µA；未进入 PD 合约为 0）
    #[serde(default)]
    pub pd_current_ua: u32,
    /// 当前 PD 合约名义功率（W）
    #[serde(default)]
    pub pd_power_w: f64,
}

/// 一次采样得到的 USB PD 能力与合约快照。
#[derive(Debug, Clone, Default)]
struct PdSnapshot {
    supported: bool,
    version: String,
    voltage_uv: u32,
    current_ua: u32,
    label: String,
}

/// Mi Mix 3 有线最大充电功率（W）
const WIRED_MAX_POWER_W: f64 = 18.0;
/// Mi Mix 3 无线最大充电功率（W）
const WIRELESS_MAX_POWER_W: f64 = 10.0;
/// 有线最大输入电流（µA）：18W @ 5V
const WIRED_MAX_UA: u32 = 3_600_000;
/// 无线最大输入电流（µA）：10W @ 5V
const WIRELESS_MAX_UA: u32 = 2_000_000;
/// qcom_smbx 驱动允许的最大输入电流（µA）
const DRIVER_MAX_UA: u32 = 4_800_000;

/// Adreno GPU devfreq 状态。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GpuState {
    pub cur_freq_mhz: u32,
    pub min_freq_mhz: u32,
    pub max_freq_mhz: u32,
    pub governor: String,
    pub available_freqs_mhz: Vec<u32>,
    /// GPU runtime PM 是否处于 suspended 状态
    #[serde(default)]
    pub suspended: bool,
}

/// WiFi 省电模式（iw dev wlan0 get/set power_save）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WifiPowerSaveState {
    pub enabled: bool,
    pub iface: String,
}

/// 外放扬声器（PulseAudio perseus_speaker 或 ALSA hw:0,2）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpeakerState {
    pub available: bool,
    pub muted: bool,
    pub volume_percent: u32,
    pub sink_name: String,
    /// `pulseaudio` 或 `alsa`
    pub backend: String,
}

/// 振动模式中的一个时间段。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VibeSegment {
    pub duration_ms: u32,
    pub strong_pct: u32,
    pub weak_pct: u32,
}

/// 振动模式：多段振动 + 是否循环。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VibePattern {
    pub segments: Vec<VibeSegment>,
    pub repeat: bool,
}

/// 屏幕背光 sysfs 路径前缀
const BACKLIGHT: &str = "/sys/class/backlight/ae94000.dsi.0";
const FRONT_FLASH_DIR: &str = "/sys/class/leds/front-flash";
const STATUS_LED: &str = "/sys/class/leds/white:status/brightness";
const STATUS_LED_MAX: &str = "/sys/class/leds/white:status/max_brightness";
const CHARGER_CURRENT_MAX: &str = "/sys/class/power_supply/pmi8998-charger/current_max";
const CHARGER_CURRENT_NOW: &str = "/sys/class/power_supply/pmi8998-charger/current_now";
const CHARGER_VOLTAGE_NOW: &str = "/sys/class/power_supply/pmi8998-charger/voltage_now";
const CHARGER_ONLINE: &str = "/sys/class/power_supply/pmi8998-charger/online";
const CHARGER_USB_TYPE: &str = "/sys/class/power_supply/pmi8998-charger/usb_type";
const CHARGER_STATUS: &str = "/sys/class/power_supply/pmi8998-charger/status";
const TYPEC_CLASS: &str = "/sys/class/typec";
const POWER_SUPPLY_CLASS: &str = "/sys/class/power_supply";
const BATTERY_SUPPLY: &str = "qcom-battery";
const GPU_DEVFREQ: &str = "/sys/class/devfreq/5000000.gpu";
const WIFI_IFACE: &str = "wlan0";
const SPEAKER_SINK: &str = "perseus_speaker";
/// PulseAudio / PipeWire-pulse 套接字候选：
/// 7.3.7 已改为用户态 PipeWire（xgd，uid 1000），旧路径仅在兼容旧系统时保留。
const PULSE_SOCKET_CANDIDATES: [&str; 2] = ["/run/user/1000/pulse/native", "/run/pulse/native"];
const ALSA_SPEAKER_PCM: &str = "hw:0,2";
const RX7_VOLUME_MAX: u32 = 124;

/// 振动是否正在进行（供状态查询）
static VIBRATING: AtomicBool = AtomicBool::new(false);
/// 熄屏期间持有的触摸 evdev 独占句柄（None = 未抑制）。
static TOUCH_GRAB: Mutex<Option<fs::File>> = Mutex::new(None);
/// CPU 使用率是否联动状态 LED 亮度。
static CPU_STATUS_LED_LINK: AtomicBool = AtomicBool::new(false);
/// CPU 联动：低于此使用率熄灭
const CPU_LINK_THRESHOLD: f64 = 30.0;
/// CPU 联动：超过阈值后的最低亮度（%）
const CPU_LINK_MIN_BRIGHTNESS: u32 = 8;
/// 指数平滑系数（越大响应越快）
const CPU_LINK_SMOOTH_ALPHA: f64 = 0.35;
/// 亮度变化小于该值时不写 sysfs（%）
const CPU_LINK_WRITE_THRESHOLD: u32 = 2;
static CPU_LINK_SMOOTHED: Mutex<f64> = Mutex::new(0.0);
static CPU_LINK_LAST_WRITTEN: AtomicU32 = AtomicU32::new(0);
static CPU_LINK_CURRENT_BRIGHTNESS: AtomicU32 = AtomicU32::new(0);
/// 仅供电不充电模式（qcom_smbx 通过 status 挂起输入充电）。
static CHARGE_POWER_ONLY: AtomicBool = AtomicBool::new(false);
static LAST_CHARGER_ONLINE: AtomicBool = AtomicBool::new(false);
/// 最后一次用户请求的充电电流上限，和驱动当前实际限流分开展示。
static TARGET_CHARGE_CURRENT_UA: AtomicU32 = AtomicU32::new(0);
/// HVDCP/QC 认证结果（插入充电器时解析一次内核日志，形如 "QC 3.0"）。
static QC_LABEL: OnceLock<Mutex<String>> = OnceLock::new();
/// 本次插入充电器的时刻，用于决定 QC 认证日志的重试窗口。
static PLUG_INSTANT: OnceLock<Mutex<Option<std::time::Instant>>> = OnceLock::new();
/// 本次插入时的系统 uptime（秒）：只接受这之后产生的 HVDCP 日志，避免把
/// 上一次 QC 充电器在 15 分钟窗口内的旧日志误算到本次插入上。
/// None = 服务启动时已插着充电器，允许用 15 分钟窗口恢复上次结论。
static PLUG_UPTIME: OnceLock<Mutex<Option<f64>>> = OnceLock::new();
/// 是否已经读过一次充电状态；用于区分「服务启动时已插电」与真实新插入。
static CHARGING_SAMPLED: AtomicBool = AtomicBool::new(false);
/// 振动模式的后台线程句柄
static VIBRATE_HANDLE: Mutex<Option<thread::JoinHandle<()>>> = Mutex::new(None);

fn read_sysfs(path: &str) -> String {
    fs::read_to_string(path).unwrap_or_default().trim().to_string()
}

fn read_path(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default().trim().to_string()
}

fn write_sysfs(path: &str, value: &str) -> Result<(), String> {
    fs::write(path, value).map_err(|e| format!("write {} failed: {}", path, e))
}

fn command_path(candidates: &[&str]) -> String {
    candidates
        .iter()
        .find(|path| path.contains('/') && Path::new(path).exists())
        .or_else(|| candidates.last())
        .unwrap_or(&"")
        .to_string()
}

fn iw_cmd() -> String {
    command_path(&["/usr/sbin/iw", "/sbin/iw", "/usr/bin/iw", "/bin/iw", "iw"])
}

fn amixer_cmd() -> String {
    command_path(&["/usr/sbin/amixer", "/usr/bin/amixer", "amixer"])
}

fn pactl_cmd() -> String {
    command_path(&["/usr/bin/pactl", "/bin/pactl", "pactl"])
}

fn pulse_socket() -> Option<&'static str> {
    PULSE_SOCKET_CANDIDATES.iter().copied().find(|path| Path::new(path).exists())
}

fn pulse_server_available() -> bool {
    pulse_socket().is_some()
}

fn run_command(name: &str, args: &[&str], env: Option<(&str, &str)>) -> Result<String, String> {
    let mut cmd = std::process::Command::new(name);
    cmd.args(args);
    if let Some((key, val)) = env {
        cmd.env(key, val);
    }
    let output = cmd.output().map_err(|e| format!("{name} failed: {e}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        Err(if stderr.is_empty() { stdout } else { stderr })
    }
}

fn run_pactl(args: &[&str]) -> Result<String, String> {
    let socket = pulse_socket().ok_or_else(|| "未找到 PulseAudio / PipeWire-pulse 套接字".to_string())?;
    let server = format!("unix:{socket}");
    run_command(&pactl_cmd(), args, Some(("PULSE_SERVER", &server)))
}

fn run_amixer_cset(control: &str, value: &str) {
    let _ = std::process::Command::new(amixer_cmd()).args(["-c", "0", "cset", control, value]).output();
}

/// 确保外放 mixer 路由已打开（MultiMedia3 / QUAT_MI2S_RX）。
fn apply_speaker_alsa_route() {
    const CSETS: [(&str, &str); 9] = [
        ("name=QUAT_MI2S_RX Audio Mixer MultiMedia3", "1"),
        ("name=COMP7 Switch", "1"),
        ("name=COMP8 Switch", "1"),
        ("name=RX INT7_1 MIX1 INP0", "RX0"),
        ("name=RX INT8_1 MIX1 INP0", "RX1"),
        ("name=RX INT7_1 INTERP", "RX INT7_1 MIX1"),
        ("name=RX INT8_1 INTERP", "RX INT8_1 MIX1"),
        ("name=SLIMBUS_0_RX Audio Mixer MultiMedia1", "0"),
        ("name=SLIMBUS_0_RX Audio Mixer MultiMedia2", "0"),
    ];
    for (control, value) in CSETS {
        run_amixer_cset(control, value);
    }
}

fn alsa_rx_volume_to_percent(raw: u32) -> u32 {
    if RX7_VOLUME_MAX == 0 {
        return 0;
    }
    ((raw.min(RX7_VOLUME_MAX) as f64 / RX7_VOLUME_MAX as f64) * 100.0).round() as u32
}

fn percent_to_alsa_rx_volume(percent: u32) -> u32 {
    ((percent.min(100) as f64 / 100.0) * RX7_VOLUME_MAX as f64).round() as u32
}

fn parse_pactl_volume_percent(text: &str) -> Option<u32> {
    for part in text.split_whitespace() {
        if part.ends_with('%') {
            return part.trim_end_matches('%').parse().ok();
        }
    }
    None
}

fn parse_pactl_mute(text: &str) -> bool {
    text.lines().find(|line| line.starts_with("Mute:")).map(|line| line.contains("yes")).unwrap_or(false)
}

fn pulse_sink_available() -> bool {
    if !pulse_server_available() {
        return false;
    }
    run_pactl(&["list", "short", "sinks"])
        .map(|out| out.lines().any(|line| line.contains(SPEAKER_SINK)))
        .unwrap_or(false)
}

fn read_speaker_state() -> SpeakerState {
    apply_speaker_alsa_route();

    if pulse_sink_available() {
        let volume_percent = run_pactl(&["get-sink-volume", SPEAKER_SINK])
            .ok()
            .and_then(|out| parse_pactl_volume_percent(&out))
            .unwrap_or(0);
        let muted = run_pactl(&["get-sink-mute", SPEAKER_SINK]).ok().map(|out| parse_pactl_mute(&out)).unwrap_or(false);
        return SpeakerState {
            available: true,
            muted,
            volume_percent,
            sink_name: SPEAKER_SINK.to_string(),
            backend: "pulseaudio".into(),
        };
    }

    let card_exists = Path::new("/proc/asound/card0").exists();
    let rx7_raw: u32 = std::process::Command::new(amixer_cmd())
        .args(["-c", "0", "cget", "name=RX7 Digital Volume"])
        .output()
        .ok()
        .and_then(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .find_map(|line| line.trim().strip_prefix(": values="))
                .and_then(|v| v.parse().ok())
        })
        .unwrap_or(0);

    SpeakerState {
        available: card_exists,
        muted: rx7_raw == 0,
        volume_percent: alsa_rx_volume_to_percent(rx7_raw),
        sink_name: ALSA_SPEAKER_PCM.to_string(),
        backend: if card_exists { "alsa".into() } else { "none".into() },
    }
}

/// 调用外部 vibrate 命令触发一次振动。
fn run_vibrate(duration_ms: u32) -> Result<(), String> {
    std::process::Command::new("vibrate")
        .arg(duration_ms.to_string())
        .output()
        .map_err(|e| format!("vibrate failed: {}", e))
        .and_then(
            |o| {
                if o.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&o.stderr).trim().to_string()) }
            },
        )
}

/// 读取当前硬件状态（LED、亮度、屏幕、振动）。
pub fn get_state() -> HardwareState {
    let white_b: u32 = read_sysfs("/sys/class/leds/white:flash/brightness").parse().unwrap_or(0);
    let yellow_b: u32 = read_sysfs("/sys/class/leds/yellow:flash/brightness").parse().unwrap_or(0);
    let flash_max: u32 = read_sysfs("/sys/class/leds/white:flash/max_brightness").parse().unwrap_or(255);

    let brightness: u32 = read_sysfs(&format!("{}/brightness", BACKLIGHT)).parse().unwrap_or(0);
    let brightness_max: u32 = read_sysfs(&format!("{}/max_brightness", BACKLIGHT)).parse().unwrap_or(2047);
    // 四舍五入取整：截断会让「设置 25% → 511/2047=24.96%」读回 24%，
    // 面板滑块（以及 Web 端）会看到自己刚设的值跳一格
    let brightness_pct =
        if brightness_max > 0 { (brightness as f64 / brightness_max as f64 * 100.0).round() as u32 } else { 0 };

    // bl_power: 0=开, 4=关
    let bl_power: u32 = read_sysfs(&format!("{}/bl_power", BACKLIGHT)).parse().unwrap_or(0);
    let screen_on = bl_power == 0;

    let status_b: u32 = read_sysfs(STATUS_LED).parse().unwrap_or(0);
    let status_max: u32 = read_sysfs(STATUS_LED_MAX).parse().unwrap_or(511);
    let status_pct = if status_max > 0 { (status_b as f64 / status_max as f64 * 100.0) as u32 } else { 0 };

    HardwareState {
        flashlight: FlashlightState {
            white_on: white_b > 0,
            white_brightness: white_b,
            yellow_on: yellow_b > 0,
            yellow_brightness: yellow_b,
            max_brightness: flash_max,
        },
        front_flash: read_front_flash_state(),
        status_led: StatusLedState {
            on: status_b > 0,
            brightness: status_b,
            max_brightness: status_max,
            percent: status_pct,
        },
        cpu_status_led_link: read_cpu_status_led_link_state(),
        brightness: BrightnessState { current: brightness, max: brightness_max, percent: brightness_pct },
        screen_on,
        vibrating: VIBRATING.load(Ordering::Relaxed),
        charging: read_charging_state(),
        gpu: read_gpu_state(),
        wifi_power_save: read_wifi_power_save(),
        speaker: read_speaker_state(),
    }
}

fn read_supply_field(supply: &str, field: &str) -> String {
    read_sysfs(&format!("/sys/class/power_supply/{supply}/{field}"))
}

fn charge_power_w(voltage_uv: u32, current_ua: i32) -> f64 {
    if voltage_uv == 0 || current_ua <= 0 {
        return 0.0;
    }
    (voltage_uv as f64 * current_ua as f64) / 1_000_000_000_000.0
}

fn charge_mode_name(power_only: bool) -> String {
    if power_only { "power_only".into() } else { "normal".into() }
}

/// 向 qcom_smbx 写入充电挂起：0 = 仅供电，1 = 恢复充电。
fn apply_charge_mode_hw(power_only: bool) -> Result<(), String> {
    let val = if power_only { "0" } else { "1" };
    write_sysfs(CHARGER_STATUS, val)
}

fn maybe_reapply_charge_mode(charger_online: bool) -> bool {
    let was_online = LAST_CHARGER_ONLINE.swap(charger_online, Ordering::Relaxed);
    if charger_online && !was_online {
        let power_only = CHARGE_POWER_ONLY.load(Ordering::Relaxed);
        let _ = apply_charge_mode_hw(power_only);
        let target_ua = TARGET_CHARGE_CURRENT_UA.load(Ordering::Relaxed);
        if target_ua > 0 && !power_only {
            let _ = write_sysfs(CHARGER_CURRENT_MAX, &target_ua.to_string());
        }
    }
    was_online
}

/// 从 usb_type 文本取当前协商项，形如 `"[DCP] Unknown SDP CDP"` → `"DCP"`。
fn parse_usb_type_now(raw: &str) -> String {
    if let Some(start) = raw.find('[')
        && let Some(rel_end) = raw[start..].find(']')
    {
        return raw[start + 1..start + rel_end].trim().to_string();
    }
    raw.split_whitespace().next().unwrap_or("").to_string()
}

fn is_pd_usb_type(raw: &str) -> bool {
    if let Some(start) = raw.find('[')
        && let Some(rel_end) = raw[start..].find(']')
    {
        let active = raw[start + 1..start + rel_end].trim();
        return active == "PD" || active.starts_with("PD_");
    }
    raw.split_whitespace()
        .map(|token| token.trim_matches(|c| c == '[' || c == ']'))
        .any(|token| token == "PD" || token.starts_with("PD_"))
}

fn valid_pd_revision(raw: &str) -> bool {
    let raw = raw.trim();
    !raw.is_empty() && raw != "0" && raw != "0.0"
}

fn pd_revision(port: &str, partner: &str) -> String {
    if valid_pd_revision(port) {
        port.trim().to_string()
    } else if valid_pd_revision(partner) {
        partner.trim().to_string()
    } else {
        String::new()
    }
}

fn format_contract_voltage(voltage_uv: u32) -> String {
    let tenths = (voltage_uv as f64 / 100_000.0).round() as u32;
    if tenths.is_multiple_of(10) { format!("{}V", tenths / 10) } else { format!("{}.{}V", tenths / 10, tenths % 10) }
}

fn format_contract_current(current_ua: u32) -> String {
    if current_ua >= 1_000_000 {
        let tenths = (current_ua as f64 / 100_000.0).round() as u32;
        if tenths.is_multiple_of(10) {
            format!("{}A", tenths / 10)
        } else {
            format!("{}.{}A", tenths / 10, tenths % 10)
        }
    } else {
        format!("{}mA", (current_ua + 500) / 1000)
    }
}

fn format_pd_label(version: &str, voltage_uv: u32, current_ua: u32) -> String {
    let mut label = String::from("PD");
    if !version.is_empty() {
        label.push(' ');
        label.push_str(version);
    }
    if voltage_uv > 0 && current_ua > 0 {
        label.push_str(" · ");
        label.push_str(&format_contract_voltage(voltage_uv));
        label.push('/');
        label.push_str(&format_contract_current(current_ua));
    }
    label
}

fn find_tcpm_source_from(power_supply_class: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(power_supply_class).ok()?;
    let mut offline = None;
    for entry in entries.flatten() {
        if !entry.file_name().to_string_lossy().starts_with("tcpm-source-psy-") {
            continue;
        }
        let path = entry.path();
        if read_path(&path.join("online")) == "1" {
            return Some(path);
        }
        offline.get_or_insert(path);
    }
    offline
}

/// 读取 Type-C/PD 能力与当前合约。
///
/// 关键点：
/// - “支持 PD”来自 partner 的 `supports_usb_power_delivery`；
/// - revision 来自 port（本机实测 partner revision 在协商后仍可能为 `0.0`）；
/// - 合约电压/电流来自 `tcpm-source-psy-*`，不是 PMIC 的输入限流节点。
fn read_usb_pd(source: ChargeSource) -> PdSnapshot {
    read_usb_pd_from(Path::new(TYPEC_CLASS), Path::new(POWER_SUPPLY_CLASS), source)
}

fn read_usb_pd_from(typec_class: &Path, power_supply_class: &Path, source: ChargeSource) -> PdSnapshot {
    if source != ChargeSource::Wired {
        return PdSnapshot::default();
    }

    let mut supported = false;
    let mut active_port = false;
    let mut version = String::new();
    if let Ok(entries) = fs::read_dir(typec_class) {
        let mut ports: Vec<(String, PathBuf)> = entries
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with("port") && !name.contains('-') && entry.path().is_dir() {
                    Some((name, entry.path()))
                } else {
                    None
                }
            })
            .collect();
        ports.sort_by(|a, b| a.0.cmp(&b.0));

        for (name, port_path) in ports {
            let partner_path = typec_class.join(format!("{name}-partner"));
            let partner_supports = read_path(&partner_path.join("supports_usb_power_delivery")) == "yes";
            let port_revision = pd_revision(
                &read_path(&port_path.join("usb_power_delivery_revision")),
                &read_path(&partner_path.join("usb_power_delivery_revision")),
            );
            let operation = read_path(&port_path.join("power_operation_mode"));
            let role = read_path(&port_path.join("power_role"));
            let is_sink = role == "sink" || role.contains("[sink]");
            let pd_operation = operation == "usb_power_delivery" && is_sink;

            if partner_supports || pd_operation {
                supported = true;
                if version.is_empty() || !port_revision.is_empty() {
                    version = port_revision;
                }
            }
            if partner_supports && pd_operation {
                active_port = true;
            }
        }
    }

    let Some(source_dir) = find_tcpm_source_from(power_supply_class) else {
        return PdSnapshot { supported, version, ..PdSnapshot::default() };
    };
    let online = read_path(&source_dir.join("online")) == "1";
    let usb_type = read_path(&source_dir.join("usb_type"));
    let pd_contract = online && is_pd_usb_type(&usb_type);
    if !online || (!pd_contract && !active_port) {
        return PdSnapshot { supported, version, ..PdSnapshot::default() };
    }

    let voltage_now = read_path(&source_dir.join("voltage_now")).parse::<u32>().unwrap_or(0);
    let voltage_max = read_path(&source_dir.join("voltage_max")).parse::<u32>().unwrap_or(0);
    let voltage_uv = if voltage_now > 0 { voltage_now } else { voltage_max };
    let current_ua = read_path(&source_dir.join("current_max")).parse::<u32>().unwrap_or(0);
    if voltage_uv > 0 && current_ua > 0 {
        supported = true;
    }
    let label = if voltage_uv > 0 && current_ua > 0 {
        format_pd_label(&version, voltage_uv, current_ua)
    } else {
        String::new()
    };

    PdSnapshot { supported, version, voltage_uv, current_ua, label }
}

fn qc_label_store() -> &'static Mutex<String> {
    QC_LABEL.get_or_init(|| Mutex::new(String::new()))
}

fn plug_instant() -> &'static Mutex<Option<std::time::Instant>> {
    PLUG_INSTANT.get_or_init(|| Mutex::new(None))
}

fn plug_uptime() -> &'static Mutex<Option<f64>> {
    PLUG_UPTIME.get_or_init(|| Mutex::new(None))
}

fn clear_qc_label() {
    if let Ok(mut g) = qc_label_store().lock() {
        g.clear();
    }
}

fn read_uptime_secs() -> f64 {
    std::fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|s| s.split_whitespace().next().and_then(|v| v.parse().ok()))
        .unwrap_or(0.0)
}

/// 解析内核日志里 qcom_smbx 的 HVDCP 认证结论：
/// 成功 `... HVDCP 3.0 adapter detected, input current limit set to ...`，
/// 失败 `... HVDCP: no quick charge adapter detected`。
///
/// 取窗口内**最后一条** HVDCP 记录（成功/失败都算）。`after_uptime` 为
/// Some 时只认本次插入之后的内核日志（允许 1 秒时钟余量），防止刚拔掉
/// QC 充电器再插电脑/普通充电器时复用上一次的 "HVDCP 3.0" 日志；None
/// 用于服务重启恢复（15 分钟窗口）。
fn refresh_qc_label(after_uptime: Option<f64>) {
    const WINDOW_S: f64 = 900.0;
    let text = std::process::Command::new("dmesg")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    let uptime = read_uptime_secs();

    let mut last_ts = -1.0f64;
    let mut decision: Option<String> = None;
    for line in text.lines() {
        if !line.contains("HVDCP") {
            continue;
        }
        let (Some(open), Some(close)) = (line.find('['), line.find(']')) else {
            continue;
        };
        let ts: f64 = line[open + 1..close].trim().parse().unwrap_or(-1.0);
        if ts < 0.0 || uptime - ts > WINDOW_S || ts < last_ts {
            continue;
        }
        if let Some(min_ts) = after_uptime
            && ts + 1.0 < min_ts
        {
            continue;
        }
        last_ts = ts;
        if line.contains("no quick charge adapter") {
            decision = Some(String::new());
        } else if let Some(idx) = line.find("HVDCP ") {
            let ver = line[idx + "HVDCP ".len()..].split_whitespace().next().unwrap_or("");
            if ver == "2.0" || ver == "3.0" {
                decision = Some(format!("QC {ver}"));
            }
        }
    }
    if let Some(label) = decision
        && let Ok(mut g) = qc_label_store().lock()
    {
        *g = label;
    }
}

/// 屏上用的协议短标签：无线单列 Qi；USB 侧已协商的 PD 合约最优先，
/// 其次 QC 认证结论，再按"电压抬升/限流抬升"推断快充，最后退回 usb_type；
/// 未接充电器显示未连接。
fn protocol_label(
    usb_type_now: &str,
    current_max_ua: u32,
    charger_voltage_uv: u32,
    source: ChargeSource,
    qc: &str,
    pd: &str,
) -> String {
    match source {
        ChargeSource::None => return "未连接".into(),
        ChargeSource::Wireless => return "Qi".into(),
        ChargeSource::Wired => {}
    }
    if !pd.is_empty() {
        return pd.to_string();
    }
    if matches!(usb_type_now, "SDP" | "CDP") {
        // 数据端口（电脑 / 带数据线的充电口）不是 QC 快充；即使内核日志里
        // 还留着上次 QC 充电器的 HVDCP 成功记录，也不能沿用。
        return usb_type_now.to_string();
    }
    if !qc.is_empty() {
        return qc.to_string();
    }
    if current_max_ua >= 3_000_000 || charger_voltage_uv >= 6_500_000 {
        return "QC 快充".into();
    }
    match usb_type_now {
        "" | "Unknown" => "识别中".into(),
        other => other.to_string(),
    }
}

fn read_charging_state() -> ChargingState {
    let current_max_ua: u32 = read_sysfs(CHARGER_CURRENT_MAX).parse().unwrap_or(0);
    // pmi8998 的 online 只代表 USB 输入；无线充电要走 idt 节点
    let charger_online = read_sysfs(CHARGER_ONLINE) == "1";
    let usb_type = read_sysfs(CHARGER_USB_TYPE);
    let usb_type_now = parse_usb_type_now(&usb_type);
    let is_data_port = matches!(usb_type_now.as_str(), "SDP" | "CDP");
    let source = charge::source(charger_online);
    let pd = read_usb_pd(source);
    let powered = source != ChargeSource::None;
    let first_sample = !CHARGING_SAMPLED.swap(true, Ordering::Relaxed);
    let was_online = maybe_reapply_charge_mode(charger_online);
    if !powered {
        // 拔掉后清空，避免下次插普通充电器时残留上一次的 QC 标签
        clear_qc_label();
        if let Ok(mut g) = plug_instant().lock() {
            *g = None;
        }
        if let Ok(mut g) = plug_uptime().lock() {
            *g = None;
        }
    } else if source != ChargeSource::Wired {
        // 无线充电没有 HVDCP 握手，QC 标签无意义，直接清掉
        clear_qc_label();
    } else if !pd.label.is_empty() {
        // PD 合约已经明确时不再解析/沿用 HVDCP 日志
        clear_qc_label();
    } else {
        // 服务启动时已经插着充电器：`maybe_reapply_charge_mode` 同样返回 false，
        // 但这不是一次新的物理插入，允许按 15 分钟窗口恢复上次 HVDCP 结论。
        let restarted_online = first_sample && !was_online;
        let fresh_plug = !was_online && !restarted_online;
        if !was_online && let Ok(mut g) = plug_instant().lock() {
            *g = Some(std::time::Instant::now());
        }
        let mut fresh_uptime = None;
        if fresh_plug {
            let up = read_uptime_secs();
            fresh_uptime = Some(up);
            if let Ok(mut g) = plug_uptime().lock() {
                *g = Some(up);
            }
            // 新插入先清掉上一次的 QC 结论，只接受插入之后的 HVDCP 内核日志
            clear_qc_label();
        }
        if is_data_port {
            // SDP/CDP 是数据口（电脑等），不可能走 QC2/QC3，清掉旧标签
            clear_qc_label();
        } else if fresh_plug {
            refresh_qc_label(fresh_uptime);
        } else if restarted_online {
            refresh_qc_label(None);
        } else {
            // HVDCP 握手要几秒才打日志：插上后 30s 内没拿到标签就每轮重试
            let elapsed =
                plug_instant().lock().ok().and_then(|g| g.map(|t| t.elapsed().as_secs_f32())).unwrap_or(999.0);
            let empty = qc_label_store().lock().map(|g| g.is_empty()).unwrap_or(false);
            if empty && elapsed < 30.0 {
                let after = plug_uptime().lock().ok().and_then(|g| *g);
                refresh_qc_label(after);
            }
        }
    }
    let charge_mode = charge_mode_name(CHARGE_POWER_ONLY.load(Ordering::Relaxed));

    // 充电器侧（PMI8998 SMB2 输入侧，无线充电时无读数）
    let charger_voltage_uv: u32 = read_sysfs(CHARGER_VOLTAGE_NOW).parse().unwrap_or(0);
    let charger_current_ua: i32 = read_sysfs(CHARGER_CURRENT_NOW).parse().unwrap_or(0);
    // 电池侧（qcom-battery / PMI8998 FG）
    let battery_voltage_uv: u32 = read_supply_field(BATTERY_SUPPLY, "voltage_now").parse().unwrap_or(0);
    let battery_current_ua: i32 = read_supply_field(BATTERY_SUPPLY, "current_now").parse().unwrap_or(0);

    let mut voltage_now_uv = charger_voltage_uv;
    let mut current_now_ua = charger_current_ua;

    // 无线没有 SMB2 输入读数，功率必须从电池侧取
    if powered && (voltage_now_uv == 0 || current_now_ua <= 0) {
        voltage_now_uv = if battery_voltage_uv > 0 { battery_voltage_uv } else { voltage_now_uv };
        if battery_current_ua > 0 {
            current_now_ua = battery_current_ua;
        }
    }

    let power_w = charge_power_w(voltage_now_uv, current_now_ua);
    let qc_label = qc_label_store().lock().map(|g| g.clone()).unwrap_or_default();
    let protocol_label =
        protocol_label(&usb_type_now, current_max_ua, charger_voltage_uv, source, &qc_label, &pd.label);
    let pd_power_w = charge_power_w(pd.voltage_uv, pd.current_ua as i32);

    ChargingState {
        current_max_ua,
        target_current_max_ua: TARGET_CHARGE_CURRENT_UA.load(Ordering::Relaxed),
        current_now_ua,
        voltage_now_uv,
        power_w,
        charger_online,
        usb_type,
        charge_source: source.as_str().into(),
        charge_label: source.label().into(),
        wireless_charging: source == ChargeSource::Wireless,
        wired_max_ua: WIRED_MAX_UA,
        wireless_max_ua: WIRELESS_MAX_UA,
        charge_mode,
        charger_voltage_uv,
        charger_current_ua,
        battery_voltage_uv,
        battery_current_ua,
        usb_type_now,
        qc_label,
        protocol_label,
        pd_supported: pd.supported,
        pd_version: pd.version,
        pd_voltage_uv: pd.voltage_uv,
        pd_current_ua: pd.current_ua,
        pd_power_w,
    }
}

fn cap_charge_current(microamps: u32, charge_source: &str) -> Result<u32, String> {
    if microamps == 0 {
        return Ok(0);
    }
    let type_max = match charge_source {
        "wireless" => WIRELESS_MAX_UA,
        _ => WIRED_MAX_UA,
    };
    if microamps > type_max {
        return Err(format!(
            "超过{}充电上限 {}（约 {}W）",
            if charge_source == "wireless" { "无线" } else { "有线" },
            fmt_ua_label(type_max),
            if charge_source == "wireless" { WIRELESS_MAX_POWER_W } else { WIRED_MAX_POWER_W }
        ));
    }
    Ok(microamps.min(DRIVER_MAX_UA))
}

fn fmt_ua_label(ua: u32) -> String {
    if ua >= 1_000_000 { format!("{:.1}A", ua as f64 / 1_000_000.0) } else { format!("{}mA", ua / 1000) }
}

fn hz_to_mhz(hz: u64) -> u32 {
    (hz / 1_000_000) as u32
}

fn read_gpu_state() -> GpuState {
    let cur = read_sysfs(&format!("{}/cur_freq", GPU_DEVFREQ)).parse::<u64>().unwrap_or(0);
    let min = read_sysfs(&format!("{}/min_freq", GPU_DEVFREQ)).parse::<u64>().unwrap_or(0);
    let max = read_sysfs(&format!("{}/max_freq", GPU_DEVFREQ)).parse::<u64>().unwrap_or(0);
    let governor = read_sysfs(&format!("{}/governor", GPU_DEVFREQ));
    let available_freqs_mhz = read_sysfs(&format!("{}/available_frequencies", GPU_DEVFREQ))
        .split_whitespace()
        .filter_map(|v| v.parse::<u64>().ok())
        .map(hz_to_mhz)
        .collect();

    let runtime_status = read_sysfs("/sys/bus/platform/devices/5000000.gpu/power/runtime_status");
    let suspended = runtime_status.trim() == "suspended";

    GpuState {
        cur_freq_mhz: hz_to_mhz(cur),
        min_freq_mhz: hz_to_mhz(min),
        max_freq_mhz: hz_to_mhz(max),
        governor,
        available_freqs_mhz,
        suspended,
    }
}

fn read_wifi_power_save() -> WifiPowerSaveState {
    let enabled = match std::process::Command::new(iw_cmd()).args(["dev", WIFI_IFACE, "get", "power_save"]).output() {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).to_lowercase().contains("on"),
        _ => false,
    };
    WifiPowerSaveState { enabled, iface: WIFI_IFACE.to_string() }
}

/// 开关手电筒 LED（"white" 或 "yellow"）。
pub fn set_flashlight(led: &str, on: bool) -> Result<(), String> {
    let path = match led {
        "white" => "/sys/class/leds/white:flash/brightness",
        "yellow" => "/sys/class/leds/yellow:flash/brightness",
        _ => return Err("invalid LED".to_string()),
    };
    let max: u32 = read_sysfs(&format!("/sys/class/leds/{}:flash/max_brightness", led)).parse().unwrap_or(255);
    let val = if on { max.to_string() } else { "0".to_string() };
    write_sysfs(path, &val)
}

fn front_flash_path(name: &str) -> String {
    format!("{FRONT_FLASH_DIR}/{name}")
}

fn front_flash_available() -> bool {
    Path::new(&front_flash_path("brightness")).exists()
}

fn read_front_flash_state() -> FrontFlashState {
    if !front_flash_available() {
        return FrontFlashState {
            available: false,
            torch_on: false,
            torch_brightness: 0,
            max_torch_brightness: 255,
            flash_brightness: 0,
            max_flash_brightness: 750_000,
            flash_timeout_ms: 0,
            max_flash_timeout_ms: 1280,
        };
    }

    let torch_brightness: u32 = read_sysfs(&front_flash_path("brightness")).parse().unwrap_or(0);
    let max_torch_brightness: u32 = read_sysfs(&front_flash_path("max_brightness")).parse().unwrap_or(255);
    let flash_brightness: u32 = read_sysfs(&front_flash_path("flash_brightness")).parse().unwrap_or(0);
    let max_flash_brightness: u32 = read_sysfs(&front_flash_path("max_flash_brightness")).parse().unwrap_or(750_000);
    let flash_timeout_us: u32 = read_sysfs(&front_flash_path("flash_timeout")).parse().unwrap_or(0);
    let max_flash_timeout_us: u32 = read_sysfs(&front_flash_path("max_flash_timeout")).parse().unwrap_or(1_280_000);

    FrontFlashState {
        available: true,
        torch_on: torch_brightness > 0,
        torch_brightness,
        max_torch_brightness,
        flash_brightness,
        max_flash_brightness,
        flash_timeout_ms: flash_timeout_us / 1000,
        max_flash_timeout_ms: max_flash_timeout_us / 1000,
    }
}

/// 设置前置闪光灯常亮亮度（0 关闭；1..max 常亮）。返回写入后的实际值。
pub fn set_front_flash_torch(brightness: u32) -> Result<u32, String> {
    if !front_flash_available() {
        return Err("front-flash not available".to_string());
    }
    let max: u32 = read_sysfs(&front_flash_path("max_brightness")).parse().unwrap_or(255);
    let val = brightness.min(max);
    write_sysfs(&front_flash_path("brightness"), &val.to_string())?;
    Ok(val)
}

/// 开关前置闪光灯常亮（开启时使用最大亮度）。
pub fn set_front_flash_torch_on(on: bool) -> Result<u32, String> {
    if on {
        let max: u32 = read_sysfs(&front_flash_path("max_brightness")).parse().unwrap_or(255);
        set_front_flash_torch(max)
    } else {
        set_front_flash_torch(0)
    }
}

/// 触发一次前置闪光灯（前置补光）。返回实际写入的亮度与时长（毫秒）。
pub fn strobe_front_flash(brightness: Option<u32>, timeout_ms: Option<u32>) -> Result<(u32, u32), String> {
    if !front_flash_available() {
        return Err("front-flash not available".to_string());
    }
    let max_brightness: u32 = read_sysfs(&front_flash_path("max_flash_brightness")).parse().unwrap_or(750_000);
    let max_timeout_ms = read_sysfs(&front_flash_path("max_flash_timeout")).parse::<u32>().unwrap_or(1_280_000) / 1000;
    let brightness = brightness.unwrap_or(max_brightness).clamp(1, max_brightness.max(1));
    let timeout_ms = timeout_ms.unwrap_or(500).clamp(1, max_timeout_ms.max(1));

    write_sysfs(&front_flash_path("flash_brightness"), &brightness.to_string())?;
    write_sysfs(&front_flash_path("flash_timeout"), &(timeout_ms * 1000).to_string())?;
    write_sysfs(&front_flash_path("flash_strobe"), "1")?;
    Ok((brightness, timeout_ms))
}

/// 设置屏幕亮度（0-100%）。
pub fn set_brightness(percent: u32) -> Result<(), String> {
    let max: u32 = read_sysfs(&format!("{}/max_brightness", BACKLIGHT)).parse().unwrap_or(2047);
    let val = ((percent.min(100) as f64 / 100.0) * max as f64) as u32;
    write_sysfs(&format!("{}/brightness", BACKLIGHT), &val.to_string())
}

/// 读取背光开关状态（bl_power：0=亮，4=灭；读失败按亮屏处理）。
pub fn screen_on() -> bool {
    read_sysfs(&format!("{}/bl_power", BACKLIGHT)).parse::<u32>().map(|v| v == 0).unwrap_or(true)
}

/// 按设备名解析触摸屏（stmfts）的 sysfs 事件节点。
/// 与启动器一致不硬编码 eventN：枚举顺序会随 probe 顺序变化。
fn touch_event_dir() -> Option<std::path::PathBuf> {
    for entry in fs::read_dir("/sys/class/input").ok()?.flatten() {
        if !entry.file_name().to_string_lossy().starts_with("event") {
            continue;
        }
        let name = fs::read_to_string(entry.path().join("device/name")).unwrap_or_default();
        if name.trim() == "stmfts" {
            return Some(entry.path());
        }
    }
    None
}

/// 抑制（true）/恢复（false）触摸屏输入。
///
/// 熄屏只写 `bl_power=4` 只关背光：stmfts 仍上报事件，libinput/Slint 照常把
/// 手指送进面板 —— 黑屏下点设置页会真的改亮度/主题/方向。
///
/// 这里用 `EVIOCGRAB` 独占触摸 evdev：事件只进本进程 fd（不读、直接丢），
/// libinput 收不到；亮屏 ioctl 释放即恢复。**不碰芯片 scan mode** —— 之前用
/// input 核心的 `inhibited` 会触发驱动 close/open（FTS5 `SET_SCAN_MODE`
/// 0x00/0xff），这台机器的触摸 IC 在反复切换后会整块失效（只能硬复位恢复）。
pub fn set_touch_inhibited(inhibit: bool) -> Result<(), String> {
    // EVIOCGRAB = _IOW('E', 0x90, int)
    const EVIOCGRAB: u64 = 0x4004_4590;

    let mut slot = TOUCH_GRAB.lock().unwrap_or_else(|e| e.into_inner());
    if inhibit {
        if slot.is_some() {
            return Ok(());
        }
        let Some(dir) = touch_event_dir() else { return Ok(()) };
        let Some(name) = dir.file_name() else { return Ok(()) };
        let node = Path::new("/dev/input").join(name);
        let file = fs::File::open(&node).map_err(|e| format!("open {} failed: {e}", node.display()))?;
        let ret = unsafe { libc::ioctl(file.as_raw_fd(), EVIOCGRAB as _, 1) };
        if ret < 0 {
            return Err(format!(
                "EVIOCGRAB {} failed: {}",
                node.display(),
                std::io::Error::last_os_error()
            ));
        }
        *slot = Some(file);
    } else if let Some(file) = slot.take() {
        unsafe { libc::ioctl(file.as_raw_fd(), EVIOCGRAB as _, 0) };
    }
    Ok(())
}

/// 熄屏后延迟多久进入 suspend（给面板停渲染/触摸 grab 留时间）。
const SUSPEND_DELAY: Duration = Duration::from_secs(3);
/// 每次熄屏递增；亮屏或再次熄屏会让旧的延迟任务失效。
static SUSPEND_GEN: AtomicU64 = AtomicU64::new(0);

fn suspend_enabled() -> bool {
    // 默认关闭：settings 里 power.suspend_on_screen_off = 1 才启用。缺省开启曾在
    // 面板二进制缺失时把设备留在“黑屏 + suspend”状态，改为显式 opt-in 更安全。
    device_monitor_settings::global().suspend_on_screen_off()
}

fn cancel_suspend() {
    SUSPEND_GEN.fetch_add(1, Ordering::SeqCst);
}

fn schedule_suspend() {
    if !suspend_enabled() {
        return;
    }
    let generation = SUSPEND_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let _ = thread::Builder::new().name("screen-suspend".into()).spawn(move || {
        thread::sleep(SUSPEND_DELAY);
        if SUSPEND_GEN.load(Ordering::SeqCst) != generation {
            return;
        }
        if screen_on() {
            return;
        }

        // 面板进程不在时绝不 suspend：否则黑屏 + suspend 会让用户以为死机，
        // 而且只能靠电源键/整机断电恢复。面板正在被启动器重拉时也会走这里。
        match Command::new("pgrep").args(["-f", "target/release/device-monitor-panel"]).status() {
            Ok(status) if status.success() => {}
            _ => {
                tracing::info!("screen-suspend: 面板进程不存在，跳过 suspend");
                return;
            }
        }

        // 只尝试一次；失败就放弃，绝不重试成“resume 后立刻再 suspend”的循环。
        // `-i` 需要 root 的 polkit 规则；没有规则时会失败并在 journal 留痕。
        let started = Instant::now();
        match Command::new("systemctl").args(["suspend", "-i"]).status() {
            Ok(status) if status.success() => {
                tracing::info!("screen-suspend: 已从 suspend 恢复（耗时 {:?}）", started.elapsed());
            }
            Ok(status) => {
                tracing::warn!("screen-suspend: suspend -i 退出 {status}，本次不再重试");
            }
            Err(e) => tracing::error!("screen-suspend: 无法执行 systemctl: {e}"),
        }
    });
}

/// 亮屏性能模式：设备长期插线、屏幕大部分时间熄灭，只在亮屏交互阶段抬高 GPU 频率——
/// GPU devfreq 最低频率抬到 520MHz（simple_ondemand 50ms 轮询 + 257MHz 起步会拖慢首帧），
/// 熄屏恢复 257MHz；CPU 统一使用 `schedutil` 智能调度，不再强制锁 `performance`。
pub fn apply_perf_mode(screen_on: bool) {
    let cpu_gov = "schedutil";
    if let Ok(entries) = fs::read_dir("/sys/devices/system/cpu") {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            // 只匹配 cpu0..cpu7，跳过 cpufreq/cpuidle 等目录
            if name.len() > 3 && name.starts_with("cpu") && name[3..].chars().all(|c| c.is_ascii_digit()) {
                let path = entry.path().join("cpufreq/scaling_governor");
                if path.exists() {
                    let _ = fs::write(&path, cpu_gov);
                }
            }
        }
    }
    let gpu_min = if screen_on { "520000000" } else { "257000000" };
    let _ = fs::write(format!("{}/min_freq", GPU_DEVFREQ), gpu_min);
}

/// 控制屏幕背光开关（熄屏时同步停掉触摸屏输入，避免黑屏误触）。
/// 亮屏时取消待执行的 suspend；熄屏时延迟 3 秒进入 suspend。
pub fn set_screen_power(on: bool) -> Result<(), String> {
    let was_on = screen_on();
    let val = if on { "0" } else { "4" };
    write_sysfs(&format!("{}/bl_power", BACKLIGHT), val)?;
    apply_perf_mode(on);
    if let Err(e) = set_touch_inhibited(!on) {
        tracing::warn!("set_screen_power: 触摸屏{}失败: {e}", if on { "恢复" } else { "抑制" });
    }
    if on {
        cancel_suspend();
    } else if was_on {
        schedule_suspend();
    }
    Ok(())
}

/// 触发一次振动，时长限制在 50-3000ms。
pub fn vibrate_once(duration_ms: u32) -> Result<u32, String> {
    stop_vibrate();
    let ms = duration_ms.clamp(50, 3000);
    run_vibrate(ms)?;
    Ok(ms)
}

/// 启动振动模式（后台线程循环执行各段振动）。
pub fn start_pattern(pattern: &VibePattern) -> Result<bool, String> {
    stop_vibrate();

    let segments: Vec<u32> = pattern.segments.iter().map(|s| s.duration_ms.clamp(50, 3000)).collect();
    let repeat = pattern.repeat;

    VIBRATING.store(true, Ordering::Relaxed);

    let handle = thread::spawn(move || {
        loop {
            for &dur in &segments {
                if !VIBRATING.load(Ordering::Relaxed) {
                    break;
                }
                if let Err(e) = run_vibrate(dur) {
                    tracing::error!("vibrate error: {}", e);
                    break;
                }
                thread::sleep(std::time::Duration::from_millis(50));
            }
            if !repeat || !VIBRATING.load(Ordering::Relaxed) {
                break;
            }
        }
        VIBRATING.store(false, Ordering::Relaxed);
    });

    let mut h = VIBRATE_HANDLE.lock().unwrap_or_else(|e| e.into_inner());
    *h = Some(handle);
    Ok(repeat)
}

/// 停止振动模式并清理后台线程。
pub fn stop_vibrate() {
    VIBRATING.store(false, Ordering::Relaxed);
    let mut h = VIBRATE_HANDLE.lock().unwrap_or_else(|e| e.into_inner());
    h.take();
}

/// 开关状态 LED（white:status）。
pub fn set_status_led(on: bool) -> Result<(), String> {
    CPU_STATUS_LED_LINK.store(false, Ordering::Relaxed);
    reset_cpu_link_smoothing();
    let max: u32 = read_sysfs(STATUS_LED_MAX).parse().unwrap_or(511);
    let val = if on { max.to_string() } else { "0".to_string() };
    write_sysfs(STATUS_LED, &val)
}

/// 设置状态 LED 亮度（0-100%）。
pub fn set_status_led_brightness(percent: u32) -> Result<(), String> {
    CPU_STATUS_LED_LINK.store(false, Ordering::Relaxed);
    reset_cpu_link_smoothing();
    set_status_led_brightness_raw(percent)
}

fn set_status_led_brightness_raw(percent: u32) -> Result<(), String> {
    let max: u32 = read_sysfs(STATUS_LED_MAX).parse().unwrap_or(511);
    let val = ((percent.min(100) as f64 / 100.0) * max as f64) as u32;
    write_sysfs(STATUS_LED, &val.to_string())
}

fn read_cpu_status_led_link_state() -> CpuStatusLedLinkState {
    CpuStatusLedLinkState {
        enabled: CPU_STATUS_LED_LINK.load(Ordering::Relaxed),
        threshold_pct: CPU_LINK_THRESHOLD as u32,
        link_brightness_pct: CPU_LINK_CURRENT_BRIGHTNESS.load(Ordering::Relaxed),
        smoothed_cpu_pct: *CPU_LINK_SMOOTHED.lock().unwrap_or_else(|e| e.into_inner()),
    }
}

fn reset_cpu_link_smoothing() {
    *CPU_LINK_SMOOTHED.lock().unwrap_or_else(|e| e.into_inner()) = 0.0;
    CPU_LINK_LAST_WRITTEN.store(0, Ordering::Relaxed);
    CPU_LINK_CURRENT_BRIGHTNESS.store(0, Ordering::Relaxed);
}

/// 将平滑 CPU 使用率映射为联动亮度：<= 阈值熄灭，30..100 映射 8..100。
fn map_cpu_to_link_brightness(smoothed_cpu: f64) -> u32 {
    if smoothed_cpu <= CPU_LINK_THRESHOLD {
        return 0;
    }
    let range = 100.0 - CPU_LINK_THRESHOLD;
    let normalized = ((smoothed_cpu - CPU_LINK_THRESHOLD) / range).clamp(0.0, 1.0);
    let min_b = CPU_LINK_MIN_BRIGHTNESS as f64;
    (min_b + normalized * (100.0 - min_b)).round() as u32
}

fn should_write_link_brightness(target: u32, last: u32) -> bool {
    if target == last {
        return false;
    }
    if target == 0 || last == 0 {
        return true;
    }
    target.abs_diff(last) >= CPU_LINK_WRITE_THRESHOLD
}

/// 开关 CPU 使用率联动状态 LED。
pub fn set_cpu_status_led_link(enabled: bool) -> Result<bool, String> {
    CPU_STATUS_LED_LINK.store(enabled, Ordering::Relaxed);
    if enabled {
        reset_cpu_link_smoothing();
    } else {
        reset_cpu_link_smoothing();
        set_status_led_brightness_raw(0)?;
    }
    Ok(enabled)
}

/// 后台采集时调用：开启联动后按 CPU 使用率平滑映射到 LED 亮度。
pub fn apply_cpu_status_led_link(cpu_usage: f64) -> Result<Option<u32>, String> {
    if !CPU_STATUS_LED_LINK.load(Ordering::Relaxed) {
        return Ok(None);
    }
    let cpu = cpu_usage.clamp(0.0, 100.0);
    let mut smoothed = CPU_LINK_SMOOTHED.lock().unwrap_or_else(|e| e.into_inner());
    *smoothed = CPU_LINK_SMOOTH_ALPHA * cpu + (1.0 - CPU_LINK_SMOOTH_ALPHA) * *smoothed;

    let target = map_cpu_to_link_brightness(*smoothed);
    CPU_LINK_CURRENT_BRIGHTNESS.store(target, Ordering::Relaxed);

    let last = CPU_LINK_LAST_WRITTEN.load(Ordering::Relaxed);
    if should_write_link_brightness(target, last) {
        set_status_led_brightness_raw(target)?;
        CPU_LINK_LAST_WRITTEN.store(target, Ordering::Relaxed);
    }
    Ok(Some(target))
}

/// 设置充电电流上限（µA）。0 表示不限流（由驱动默认处理）。
pub fn set_charge_current_max(microamps: u32) -> Result<u32, String> {
    let state = read_charging_state();
    if state.charge_mode == "power_only" {
        return Err("仅供电模式下无法设置充电电流，请先切换为正常充电".into());
    }
    let capped = cap_charge_current(microamps, &state.charge_source)?;
    // 0 = 不限流。**不能直接把 0 写进 current_max**：qcom_smbx 会把它当成
    // USBIN 输入限流 0，充电器完全不供电，手机改吃电池（实测 -770mA）。
    // 写当前来源的硬件上限，让 AICL 自己回落到充电器实际能给的电流。
    let write_ua = if capped == 0 {
        match state.charge_source.as_str() {
            "wireless" => WIRELESS_MAX_UA,
            _ => WIRED_MAX_UA,
        }
    } else {
        capped
    };
    write_sysfs(CHARGER_CURRENT_MAX, &write_ua.to_string())?;
    TARGET_CHARGE_CURRENT_UA.store(capped, Ordering::Relaxed);
    let actual: u32 = read_sysfs(CHARGER_CURRENT_MAX).parse().unwrap_or(0);
    // 未接入充电器时驱动可能读回 0，返回写入值供前端展示
    Ok(if actual == 0 && write_ua > 0 { write_ua } else { actual })
}

/// 设置充电模式：`power_only` = 仅供电不充电，`normal` = 正常充电。
pub fn set_charge_mode(power_only: bool) -> Result<String, String> {
    apply_charge_mode_hw(power_only)?;
    CHARGE_POWER_ONLY.store(power_only, Ordering::Relaxed);
    Ok(charge_mode_name(power_only))
}

/// 设置 GPU 最大频率（MHz），会写入 devfreq max_freq。
pub fn set_gpu_max_freq_mhz(max_mhz: u32) -> Result<u32, String> {
    let available: Vec<u64> = read_sysfs(&format!("{}/available_frequencies", GPU_DEVFREQ))
        .split_whitespace()
        .filter_map(|v| v.parse().ok())
        .collect();
    if available.is_empty() {
        return Err("GPU frequencies unavailable".to_string());
    }

    let target_hz = (max_mhz as u64) * 1_000_000;
    let chosen = available
        .iter()
        .copied()
        .filter(|&hz| hz <= target_hz)
        .max()
        .or_else(|| available.iter().copied().min())
        .ok_or_else(|| "no GPU frequency".to_string())?;

    write_sysfs(&format!("{}/max_freq", GPU_DEVFREQ), &chosen.to_string())?;
    Ok(hz_to_mhz(chosen))
}

/// 设置 WiFi 省电模式。
pub fn set_wifi_power_save(enabled: bool) -> Result<bool, String> {
    let arg = if enabled { "on" } else { "off" };
    let output = std::process::Command::new(iw_cmd())
        .args(["dev", WIFI_IFACE, "set", "power_save", arg])
        .output()
        .map_err(|e| format!("iw failed: {}", e))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(enabled)
}

/// 设置外放音量（0-100%）。
pub fn set_speaker_volume(percent: u32) -> Result<u32, String> {
    let percent = percent.min(100);
    apply_speaker_alsa_route();

    let alsa_val = percent_to_alsa_rx_volume(percent);
    run_amixer_cset("name=RX7 Digital Volume", &alsa_val.to_string());
    run_amixer_cset("name=RX8 Digital Volume", &alsa_val.to_string());

    if pulse_sink_available() {
        run_pactl(&["set-sink-volume", SPEAKER_SINK, &format!("{percent}%")])?;
        if percent > 0 {
            run_pactl(&["set-sink-mute", SPEAKER_SINK, "0"])?;
        }
    }

    Ok(read_speaker_state().volume_percent)
}

/// 静音/取消静音外放。
pub fn set_speaker_mute(muted: bool) -> Result<bool, String> {
    apply_speaker_alsa_route();

    if pulse_sink_available() {
        run_pactl(&["set-sink-mute", SPEAKER_SINK, if muted { "1" } else { "0" }])?;
    }

    if muted {
        run_amixer_cset("name=RX7 Digital Volume", "0");
        run_amixer_cset("name=RX8 Digital Volume", "0");
    } else if read_speaker_state().volume_percent == 0 {
        set_speaker_volume(50)?;
    }

    Ok(read_speaker_state().muted)
}

/// 播放 1 秒测试音（880Hz）。
pub fn play_speaker_test() -> Result<(), String> {
    apply_speaker_alsa_route();
    let state = read_speaker_state();
    if !state.available {
        return Err("扬声器不可用".into());
    }
    if state.muted || state.volume_percent == 0 {
        set_speaker_mute(false)?;
        if state.volume_percent == 0 {
            set_speaker_volume(50)?;
        }
    }

    if pulse_sink_available()
        && let Some(socket) = pulse_socket()
    {
        let server = format!("unix:{socket}");
        run_command(
            "sh",
            &[
                "-c",
                "ffmpeg -hide_banner -loglevel error -f lavfi -i 'sine=frequency=880:duration=1' -f s16le -ar 48000 -ac 2 - 2>/dev/null | pacat --raw --format=s16le --rate=48000 --channels=2",
            ],
            Some(("PULSE_SERVER", &server)),
        )?;
    } else {
        run_command(
            "sh",
            &[
                "-c",
                &format!(
                    "ffmpeg -hide_banner -loglevel error -f lavfi -i 'sine=frequency=880:duration=1' -f s16le -ar 48000 -ac 2 - 2>/dev/null | aplay -D {ALSA_SPEAKER_PCM} -f S16_LE -r 48000 -c 2 -q"
                ),
            ],
            None,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 数据口不沿用旧的qc标签() {
        // 回归：QC3 充电器拔掉后插到电脑（CDP/SDP），内核日志里还留着
        // 15 分钟内的 "HVDCP 3.0 adapter detected"，不能把电脑显示成 QC3。
        assert_eq!(
            protocol_label("CDP", 1_500_000, 4_902_343, ChargeSource::Wired, "QC 3.0", ""),
            "CDP"
        );
        assert_eq!(
            protocol_label("SDP", 500_000, 5_000_000, ChargeSource::Wired, "QC 3.0", ""),
            "SDP"
        );
    }

    #[test]
    fn dcp仍需用qc标签与升压判断() {
        assert_eq!(
            protocol_label("DCP", 3_000_000, 9_000_000, ChargeSource::Wired, "QC 3.0", ""),
            "QC 3.0"
        );
        assert_eq!(
            protocol_label("DCP", 3_000_000, 9_000_000, ChargeSource::Wired, "", ""),
            "QC 快充"
        );
        assert_eq!(protocol_label("DCP", 1_500_000, 5_000_000, ChargeSource::Wired, "", ""), "DCP");
    }

    #[test]
    fn usb_type_active_item_parsing() {
        assert_eq!(parse_usb_type_now("Unknown SDP DCP [CDP]"), "CDP");
        assert_eq!(parse_usb_type_now("Unknown SDP [DCP] CDP"), "DCP");
        assert_eq!(parse_usb_type_now("C PD [PD_PPS] PD_SPR_AVS"), "PD_PPS");
        assert_eq!(parse_usb_type_now(""), "");
    }

    #[test]
    fn pd_合约标签与版本恢复() {
        assert_eq!(pd_revision("3.0", "0.0"), "3.0");
        assert_eq!(pd_revision("", "2.0"), "2.0");
        assert_eq!(format_pd_label("3.0", 9_000_000, 2_000_000), "PD 3.0 · 9V/2A");
        assert_eq!(format_pd_label("3.0", 5_000_000, 500_000), "PD 3.0 · 5V/500mA");
        assert_eq!(format_pd_label("", 9_000_000, 1_500_000), "PD · 9V/1.5A");
        assert!(is_pd_usb_type("C PD [PD_PPS] PD_SPR_AVS PD_PPS_SPR_AVS"));
        assert!(!is_pd_usb_type("Unknown SDP [DCP] CDP PD"));
        assert!(!is_pd_usb_type("Unknown SDP [DCP] CDP"));
    }

    #[test]
    fn pd合约优先于qc推断与dcp类型() {
        assert_eq!(
            protocol_label("DCP", 1_175_000, 8_984_000, ChargeSource::Wired, "QC 3.0", "PD 3.0 · 9V/2A"),
            "PD 3.0 · 9V/2A"
        );
    }

    #[test]
    fn pd实机sysfs形态() -> anyhow::Result<()> {
        let root = std::env::temp_dir().join(format!("device-monitor-pd-test-{}", std::process::id()));
        let typec = root.join("typec");
        let typec_port = typec.join("port0");
        let partner = typec.join("port0-partner");
        let power_supply = root.join("power_supply");
        let source = power_supply.join("tcpm-source-psy-test");

        for (path, value) in [
            (typec_port.join("usb_power_delivery_revision"), "3.0\n"),
            (typec_port.join("power_operation_mode"), "usb_power_delivery\n"),
            (typec_port.join("power_role"), "source [sink]\n"),
            (partner.join("supports_usb_power_delivery"), "yes\n"),
            (partner.join("usb_power_delivery_revision"), "0.0\n"),
            (source.join("online"), "1\n"),
            (source.join("usb_type"), "C PD [PD_PPS] PD_SPR_AVS PD_PPS_SPR_AVS\n"),
            (source.join("voltage_now"), "9000000\n"),
            (source.join("voltage_max"), "9000000\n"),
            (source.join("current_max"), "2000000\n"),
        ] {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(path, value)?;
        }

        let pd = read_usb_pd_from(&typec, &power_supply, ChargeSource::Wired);
        assert!(pd.supported, "partner 的 supports_usb_power_delivery=yes 应被识别");
        assert_eq!(pd.version, "3.0");
        assert_eq!(pd.voltage_uv, 9_000_000);
        assert_eq!(pd.current_ua, 2_000_000);
        assert_eq!(pd.label, "PD 3.0 · 9V/2A");

        let _ = fs::remove_dir_all(root);
        Ok(())
    }
}

//! 面板运行期配置与跨层共享常量。
//!
//! 集中放置 HTTP 端点、几何常量、地理位置与亮度下限，避免散落在业务模块中。
//! 与 `.slint` 侧约定的几何常量（`TPS_*` / `TREND_*`）必须与页面定义保持一致。

/// 吞吐面积图盒子（`page-token.slint` 竖屏实时吞吐 508×80）。
pub(crate) const TPS_W: f32 = 508.0;
pub(crate) const TPS_H: f32 = 80.0;
/// 7 天趋势面积图盒子（`page-token.slint` 竖屏 508×40）。
pub(crate) const TREND_W: f32 = 508.0;
pub(crate) const TREND_H: f32 = 40.0;
/// 等化器柱数（CPU/内存历史，2s 采样 → 约 2 分钟窗口）。
pub(crate) const HIST_BARS: usize = 60;
/// 吞吐滑窗点数（WS 2Hz → 约 30 秒）。
pub(crate) const TPS_POINTS: usize = 60;

/// 本机 device-monitor API 根地址。
pub(crate) const BASE: &str = "http://127.0.0.1:3000/api";
/// XTokenHub API 根地址。
pub(crate) const XTB: &str = "http://127.0.0.1:9192/api/v1";
/// XTokenHub WebSocket 地址。
pub(crate) const XTB_WS: &str = "ws://127.0.0.1:9192/api/v1/ws";

/// macOS 预览（苹方）的垂直居中补偿；设备值见 `theme.slint`。
pub(crate) const MACOS_TEXT_NUDGE: f32 = 0.25;

/// 西安坐标（与旧 `screen/clock.rs` 一致）。
pub(crate) const LAT: f64 = 34.3416;
pub(crate) const LON: f64 = 108.9398;
/// 西安当地时区（中国无夏令时，固定 UTC+8）；不依赖运行机器 Local 时区，CI/预览/设备结果一致。
pub(crate) const TZ_OFFSET_HOURS: f64 = 8.0;
pub(crate) const SUN_H0_DEG: f64 = -0.833;

/// 亮度下限（%）：2% ≈ 41/2047，仍可见；再低在强光下等于黑屏，且触摸再也调不回来。
pub(crate) const MIN_BRIGHTNESS: u32 = device_monitor_settings::MIN_BRIGHTNESS;

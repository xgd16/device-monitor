//! device-monitor 物理屏面板库。
//!
//! 结构分层：
//! - `config`：端点、几何与设备常量
//! - `api`：本机 HTTP 客户端、错误类型与信封解析
//! - `runtime`：UI 事件循环闸门、屏幕状态、模型 diff、日志与线程工具
//! - `startup`：屏幕反转的 splash / 触摸矩阵过渡
//! - `clock` / `poll` / `demo`：数据采集、时钟天气与预览数据
//! - `apps`：抽屉 App 框架（统一 [`apps::PanelApp`] 接口 + 注册表）与各 App 实现
//!   （`settings` / `terminal` / `files`）
//! - `haptic` / `keyboard` / `vpn` / `wifi`：公共能力与覆盖层
//! - `app`：进程入口装配
//!
//! 可执行文件 `device-monitor-panel` 只调用 [`run`]。

slint::include_modules!();

mod api;
mod app;
mod apps;
mod clock;
mod config;
mod demo;
mod format;
mod haptic;
mod keyboard;
mod poll;
mod runtime;
mod startup;
mod volume;
mod vpn;
mod wifi;

pub use app::run;

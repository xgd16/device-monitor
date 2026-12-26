//! device-monitor 物理屏面板库。
//!
//! 结构分层：
//! - `config`：端点、几何与设备常量
//! - `api`：本机 HTTP 客户端、错误类型与信封解析
//! - `runtime`：UI 事件循环闸门、屏幕状态、模型 diff、日志与线程工具
//! - `startup`：屏幕反转的 splash / 触摸矩阵过渡
//! - `clock` / `poll` / `demo`：数据采集、时钟天气与预览数据
//! - `haptic` / `keyboard` / `launcher` / `settings_app` / `terminal` / `vpn` / `wifi`：功能模块
//! - `app`：进程入口装配
//!
//! 可执行文件 `device-monitor-panel` 只调用 [`run`]。

slint::include_modules!();

mod api;
mod app;
mod clock;
mod config;
mod demo;
mod files;
mod files_api;
mod files_demo;
mod files_highlight;
mod files_ops;
mod format;
mod haptic;
mod keyboard;
mod launcher;
mod poll;
mod runtime;
mod settings_app;
mod startup;
mod terminal;
mod terminal_parser;
mod vpn;
mod wifi;

pub use app::run;

//! 设置 App（抽屉里的第一个 App）的桥接层。
//!
//! 页面编号：0 首页 / 1 显示与外观 / 2 网络与连接 / 3 系统 / 4 电源 / 5 蓝牙 / 6 GPS / 7 热点。
//! 职责：
//! - 设置 App 打开/关闭/子页导航（Rust 维护 page，便于知道何时需要拉取蓝牙/GPS/热点数据）；
//! - 采集间隔设置（POST /api/system/refresh）；
//! - 蓝牙设备管理：刷新、扫描、配对+自动连接、连接、断开、忘记；
//! - GPS 子页：仅在本页可见且亮屏时每 2 秒刷新 /api/network/gps，离开立即停止；
//! - 热点子页：仅在本页可见且亮屏时每 2 秒刷新 /api/network/hotspot，离开立即停止。
//!
//! 线程模型与 wifi.rs/vpn.rs 一致：UI 回调只翻状态并起工作线程，结果经
//! `ui_in_event_loop` 回到 UI。macOS 预览（demo）下走合成数据。

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use slint::{ComponentHandle, Model, SharedString, Weak};

use super::{AppMeta, PanelApp};
use crate::api::{fetch_json_timeout, post_json};
use crate::config::BASE;
use crate::poll::{apply_bluetooth_value, apply_gps, apply_hotspot, apply_sys_info};
use crate::runtime::{SCREEN_ON, UiInEventLoop, begin_ui_transition, spawn_named, sync_model, tracing_or_log};
use crate::{App, BtDevice, SettingsApp, Sys, Ui};

static SETTINGS_VISIBLE: AtomicBool = AtomicBool::new(false);
static SETTINGS_PAGE: AtomicI32 = AtomicI32::new(0);
static DEMO: AtomicBool = AtomicBool::new(false);
/// GPS 轮询代次：切页/关闭/熄屏时自增，旧线程下一拍退出。
static GPS_GEN: AtomicU64 = AtomicU64::new(0);
/// 热点轮询代次：同上。
static HOTSPOT_GEN: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy)]
enum BtAction {
    Pair,
    Connect,
    Disconnect,
    Remove,
}

impl BtAction {
    fn label(self) -> &'static str {
        match self {
            BtAction::Pair => "配对",
            BtAction::Connect => "连接",
            BtAction::Disconnect => "断开",
            BtAction::Remove => "忘记",
        }
    }
}

fn install(app: &App, weak: Weak<App>, demo: bool) {
    DEMO.store(demo, Ordering::SeqCst);
    {
        let w = weak.clone();
        app.global::<SettingsApp>().on_open(move || open(&w));
    }
    {
        let w = weak.clone();
        app.global::<SettingsApp>().on_close(move || {
            if let Some(ui) = w.upgrade() {
                do_close(&ui);
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<SettingsApp>().on_go(move |page: i32| go(&w, page));
    }
    {
        let w = weak.clone();
        app.global::<SettingsApp>().on_back(move || back(&w));
    }
    {
        let w = weak.clone();
        app.global::<SettingsApp>().on_confirm_flip(move || {
            let Some(ui) = w.upgrade() else { return };
            let g = ui.global::<SettingsApp>();
            g.set_flip_confirm(false);
            let ui_g = ui.global::<Ui>();
            let next = !ui_g.get_flip();
            tracing_or_log(&format!("设置 App 屏幕反转确认 → {next}"));
            ui_g.invoke_set_flip(next);
        });
    }
    {
        let w = weak.clone();
        app.global::<SettingsApp>().on_cancel_flip(move || {
            if let Some(ui) = w.upgrade() {
                ui.global::<SettingsApp>().set_flip_confirm(false);
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<SettingsApp>().on_set_refresh(move |secs: i32| set_refresh(&w, secs));
    }
    {
        let w = weak.clone();
        app.global::<SettingsApp>().on_bt_refresh(move || bt_refresh(&w));
    }
    {
        let w = weak.clone();
        app.global::<SettingsApp>().on_bt_scan(move || bt_scan(&w));
    }
    {
        let w = weak.clone();
        app.global::<SettingsApp>().on_bt_pair(move |address: SharedString| {
            run_bt_action(&w, address.to_string(), BtAction::Pair);
        });
    }
    {
        let w = weak.clone();
        app.global::<SettingsApp>().on_bt_connect(move |address: SharedString| {
            run_bt_action(&w, address.to_string(), BtAction::Connect);
        });
    }
    {
        let w = weak.clone();
        app.global::<SettingsApp>().on_bt_disconnect(move |address: SharedString| {
            run_bt_action(&w, address.to_string(), BtAction::Disconnect);
        });
    }
    {
        let w = weak.clone();
        app.global::<SettingsApp>().on_ask_remove_bt(move |address: SharedString, name: SharedString| {
            let Some(ui) = w.upgrade() else { return };
            let sys = ui.global::<Sys>();
            if !sys.get_bt_busy_addr().is_empty() || sys.get_bt_scanning() {
                return;
            }
            let addr = address.to_string();
            let g = ui.global::<SettingsApp>();
            g.set_bt_confirm_addr(addr.clone().into());
            g.set_bt_confirm_name(if name.is_empty() { addr.into() } else { name });
            g.set_bt_confirm(true);
        });
    }
    {
        let w = weak.clone();
        app.global::<SettingsApp>().on_cancel_remove_bt(move || {
            if let Some(ui) = w.upgrade() {
                ui.global::<SettingsApp>().set_bt_confirm(false);
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<SettingsApp>().on_confirm_remove_bt(move || {
            let Some(ui) = w.upgrade() else { return };
            let g = ui.global::<SettingsApp>();
            let addr = g.get_bt_confirm_addr().to_string();
            g.set_bt_confirm(false);
            if !addr.is_empty() {
                run_bt_action(&w, addr, BtAction::Remove);
            }
        });
    }
}

fn page_label(page: i32) -> &'static str {
    match page {
        0 => "首页",
        1 => "显示与外观",
        2 => "网络与连接",
        3 => "系统",
        4 => "电源",
        5 => "蓝牙",
        6 => "GPS",
        7 => "热点",
        _ => "未知",
    }
}

fn open(w: &Weak<App>) {
    let Some(ui) = w.upgrade() else { return };
    let g = ui.global::<SettingsApp>();
    if g.get_visible() {
        return;
    }
    g.set_visible(true);
    g.set_page(0);
    g.set_flip_confirm(false);
    g.set_bt_confirm(false);
    g.set_refresh_busy(false);
    g.set_refresh_error("".into());
    SETTINGS_VISIBLE.store(true, Ordering::SeqCst);
    SETTINGS_PAGE.store(0, Ordering::SeqCst);
    GPS_GEN.fetch_add(1, Ordering::SeqCst);
    HOTSPOT_GEN.fetch_add(1, Ordering::SeqCst);
    {
        let sys = ui.global::<Sys>();
        sys.set_bt_error("".into());
        sys.set_bt_note("".into());
    }
    tracing_or_log("设置 App → 打开");
    begin_ui_transition(w);
    refresh_system_info(w);
}

fn do_close(ui: &App) {
    let g = ui.global::<SettingsApp>();
    if !g.get_visible() {
        return;
    }
    g.set_visible(false);
    g.set_page(0);
    g.set_flip_confirm(false);
    g.set_bt_confirm(false);
    SETTINGS_VISIBLE.store(false, Ordering::SeqCst);
    SETTINGS_PAGE.store(0, Ordering::SeqCst);
    GPS_GEN.fetch_add(1, Ordering::SeqCst);
    HOTSPOT_GEN.fetch_add(1, Ordering::SeqCst);
    tracing_or_log("设置 App → 关闭");
    begin_ui_transition(&ui.as_weak());
}

/// 统一 App 接口入口（注册表只引用这一项）。
pub(super) static APP: Settings = Settings;

pub(crate) struct Settings;

impl PanelApp for Settings {
    fn meta(&self) -> AppMeta {
        AppMeta::new("settings", "设置", "显示 · 网络 · 系统", "settings")
    }

    fn init(&self, app: &App, weak: Weak<App>, demo: bool) {
        install(app, weak, demo);
    }

    fn is_open(&self, ui: &App) -> bool {
        ui.global::<SettingsApp>().get_visible()
    }

    fn open(&self, ui: &App) {
        ui.global::<SettingsApp>().invoke_open();
    }

    fn force_close(&self, ui: &App) {
        if ui.global::<SettingsApp>().get_visible() {
            do_close(ui);
            let sys = ui.global::<Sys>();
            sys.set_bt_scanning(false);
            sys.set_bt_busy_addr("".into());
        }
    }
}

fn go(w: &Weak<App>, page: i32) {
    if !(0..=7).contains(&page) {
        return;
    }
    let Some(ui) = w.upgrade() else { return };
    if ui.global::<SettingsApp>().get_page() == page {
        return;
    }
    apply_page(w, &ui, page);
}

fn back(w: &Weak<App>) {
    let Some(ui) = w.upgrade() else { return };
    let page = ui.global::<SettingsApp>().get_page();
    match page {
        5..=7 => apply_page(w, &ui, 2),
        1..=4 => apply_page(w, &ui, 0),
        _ => do_close(&ui),
    }
}

fn apply_page(w: &Weak<App>, ui: &App, page: i32) {
    let g = ui.global::<SettingsApp>();
    g.set_page(page);
    g.set_flip_confirm(false);
    g.set_bt_confirm(false);
    SETTINGS_PAGE.store(page, Ordering::SeqCst);
    GPS_GEN.fetch_add(1, Ordering::SeqCst);
    HOTSPOT_GEN.fetch_add(1, Ordering::SeqCst);
    tracing_or_log(&format!("设置 App 子页 → {}", page_label(page)));
    match page {
        3 => refresh_system_info(w),
        5 => bt_refresh(w),
        6 => start_gps_poll(w),
        7 => start_hotspot_poll(w),
        _ => {}
    }
}

// ────────────────────────── 系统信息 / 采集间隔 ──────────────────────────

fn refresh_system_info(w: &Weak<App>) {
    if DEMO.load(Ordering::SeqCst) {
        return;
    }
    let w = w.clone();
    std::thread::Builder::new()
        .name("settings-sysinfo".into())
        .spawn(move || {
            if let Ok(v) = fetch_json_timeout(&format!("{BASE}/system/info"), Duration::from_secs(4)) {
                apply_sys_info(&w, &v);
            }
            if let Ok(v) = fetch_json_timeout(&format!("{BASE}/system/refresh"), Duration::from_secs(4)) {
                let secs = v.get("refresh_secs").and_then(|x| x.as_i64()).unwrap_or(0) as i32;
                if secs > 0 {
                    w.ui_in_event_loop(move |ui| {
                        ui.global::<Sys>().set_refresh_secs(secs);
                    })
                    .ok();
                }
            }
        })
        .ok();
}

fn set_refresh(w: &Weak<App>, secs: i32) {
    if ![1, 3, 5, 10].contains(&secs) {
        return;
    }
    let Some(ui) = w.upgrade() else { return };
    {
        let g = ui.global::<SettingsApp>();
        if g.get_refresh_busy() || ui.global::<Sys>().get_refresh_secs() == secs {
            return;
        }
        g.set_refresh_busy(true);
        g.set_refresh_error("".into());
    }
    tracing_or_log(&format!("设置 App 采集间隔 → 请求 {secs}s"));
    if DEMO.load(Ordering::SeqCst) {
        let w = w.clone();
        spawn_named("settings-refresh", move || {
            std::thread::sleep(Duration::from_millis(300));
            w.ui_in_event_loop(move |ui| {
                ui.global::<SettingsApp>().set_refresh_busy(false);
                ui.global::<Sys>().set_refresh_secs(secs);
            })
            .ok();
        });
        return;
    }
    let w = w.clone();
    std::thread::Builder::new()
        .name("settings-refresh".into())
        .spawn(move || {
            let res = post_json(
                &format!("{BASE}/system/refresh"),
                &json!({ "secs": secs }),
                Duration::from_secs(6),
            );
            let _ = w.ui_in_event_loop(move |ui| {
                let g = ui.global::<SettingsApp>();
                g.set_refresh_busy(false);
                match res {
                    Ok(v) => {
                        let saved = v.get("refresh_secs").and_then(|x| x.as_i64()).unwrap_or(secs as i64) as i32;
                        ui.global::<Sys>().set_refresh_secs(saved);
                        tracing_or_log(&format!("设置 App 采集间隔 → {saved}s"));
                    }
                    Err(e) => {
                        tracing_or_log(&format!("设置 App 采集间隔失败：{e}"));
                        g.set_refresh_error(format!("设置失败：{e}").into());
                    }
                }
            });
        })
        .ok();
}

// ────────────────────────── 蓝牙 ──────────────────────────

fn bt_refresh(w: &Weak<App>) {
    let Some(ui) = w.upgrade() else { return };
    {
        let sys = ui.global::<Sys>();
        if sys.get_bt_scanning() || !sys.get_bt_busy_addr().is_empty() {
            return;
        }
    }
    if DEMO.load(Ordering::SeqCst) {
        return;
    }
    let w = w.clone();
    std::thread::Builder::new()
        .name("bt-refresh".into())
        .spawn(move || {
            let res = fetch_json_timeout(&format!("{BASE}/network/bluetooth"), Duration::from_secs(6));
            let _ = w.ui_in_event_loop(move |ui| match res {
                Ok(v) => {
                    let sys = ui.global::<Sys>();
                    if sys.get_bt_scanning() || !sys.get_bt_busy_addr().is_empty() {
                        return;
                    }
                    apply_bluetooth_value(ui, &v);
                }
                Err(e) => {
                    tracing_or_log(&format!("蓝牙状态读取失败：{e}"));
                    ui.global::<Sys>().set_bt_error(format!("读取蓝牙状态失败：{e}").into());
                }
            });
        })
        .ok();
}

fn bt_scan(w: &Weak<App>) {
    let Some(ui) = w.upgrade() else { return };
    {
        let sys = ui.global::<Sys>();
        if !sys.get_bt_on() || sys.get_bt_scanning() || !sys.get_bt_busy_addr().is_empty() || sys.get_bt_busy() {
            return;
        }
        sys.set_bt_scanning(true);
        sys.set_bt_error("".into());
        sys.set_bt_note("".into());
    }
    tracing_or_log("蓝牙 → 扫描附近设备");
    if DEMO.load(Ordering::SeqCst) {
        let w = w.clone();
        spawn_named("bt-scan", move || {
            std::thread::sleep(Duration::from_millis(600));
            w.ui_in_event_loop(move |ui| {
                let sys = ui.global::<Sys>();
                sys.set_bt_scanning(false);
                sys.set_bt_note("扫描完成 · 2 台设备（演示）".into());
            })
            .ok();
        });
        return;
    }
    let w = w.clone();
    std::thread::Builder::new()
        .name("bt-scan".into())
        .spawn(move || {
            let res = fetch_json_timeout(&format!("{BASE}/network/bluetooth/scan"), Duration::from_secs(22));
            let _ = w.ui_in_event_loop(move |ui| {
                let sys = ui.global::<Sys>();
                sys.set_bt_scanning(false);
                match res {
                    Ok(v) => {
                        apply_bluetooth_value(ui, &v);
                        let n = sys.get_bt_devices().row_count();
                        sys.set_bt_note(format!("扫描完成 · {n} 台设备").into());
                        tracing_or_log(&format!("蓝牙扫描完成：{n} 台设备"));
                    }
                    Err(e) => {
                        tracing_or_log(&format!("蓝牙扫描失败：{e}"));
                        sys.set_bt_error(format!("扫描失败：{e}").into());
                    }
                }
            });
        })
        .ok();
}

fn run_bt_action(w: &Weak<App>, address: String, action: BtAction) {
    let Some(ui) = w.upgrade() else { return };
    {
        let sys = ui.global::<Sys>();
        if sys.get_bt_scanning() || !sys.get_bt_busy_addr().is_empty() || sys.get_bt_busy() || !sys.get_bt_on() {
            return;
        }
        sys.set_bt_busy_addr(address.clone().into());
        sys.set_bt_error("".into());
        sys.set_bt_note("".into());
    }
    tracing_or_log(&format!("蓝牙 → {} {address}", action.label()));

    if DEMO.load(Ordering::SeqCst) {
        let w = w.clone();
        let target = address.clone();
        spawn_named("bt-action", move || {
            std::thread::sleep(Duration::from_millis(350));
            w.ui_in_event_loop(move |ui| {
                let sys = ui.global::<Sys>();
                let mut rows: Vec<BtDevice> = sys.get_bt_devices().iter().collect();
                match action {
                    BtAction::Remove => rows.retain(|d| d.address.as_str() != target.as_str()),
                    BtAction::Pair => {
                        for d in &mut rows {
                            if d.address.as_str() == target.as_str() {
                                d.paired = true;
                            }
                            d.connected = d.address.as_str() == target.as_str();
                        }
                    }
                    BtAction::Connect => {
                        for d in &mut rows {
                            d.connected = d.address.as_str() == target.as_str();
                        }
                    }
                    BtAction::Disconnect => {
                        for d in &mut rows {
                            if d.address.as_str() == target.as_str() {
                                d.connected = false;
                            }
                        }
                    }
                }
                sys.set_bt_devices(sync_model(sys.get_bt_devices(), rows));
                sys.set_bt_busy_addr("".into());
                let ok = match action {
                    BtAction::Pair => "配对成功，已连接（演示）",
                    BtAction::Connect => "已连接（演示）",
                    BtAction::Disconnect => "已断开（演示）",
                    BtAction::Remove => "已忘记设备（演示）",
                };
                sys.set_bt_note(ok.into());
            })
            .ok();
        });
        return;
    }

    let w = w.clone();
    std::thread::Builder::new()
        .name("bt-action".into())
        .spawn(move || {
            let res: Result<String, String> = match action {
                BtAction::Pair => {
                    let pair = post_json(
                        &format!("{BASE}/network/bluetooth/pair"),
                        &json!({ "address": &address }),
                        Duration::from_secs(32),
                    );
                    match pair {
                        Err(e) => Err(e.to_string()),
                        Ok(v) => {
                            let pair_msg = v.get("message").and_then(Value::as_str).unwrap_or("配对成功").to_string();
                            match post_json(
                                &format!("{BASE}/network/bluetooth/connect"),
                                &json!({ "address": &address }),
                                Duration::from_secs(26),
                            ) {
                                Ok(_) => Ok(format!("{pair_msg}，已连接")),
                                Err(e) => Err(format!("{pair_msg}，但连接失败：{e}")),
                            }
                        }
                    }
                }
                BtAction::Connect => post_json(
                    &format!("{BASE}/network/bluetooth/connect"),
                    &json!({ "address": &address }),
                    Duration::from_secs(26),
                )
                .map(|v| v.get("message").and_then(Value::as_str).unwrap_or("已连接").to_string())
                .map_err(|e| e.to_string()),
                BtAction::Disconnect => post_json(
                    &format!("{BASE}/network/bluetooth/disconnect"),
                    &json!({ "address": &address }),
                    Duration::from_secs(22),
                )
                .map(|v| v.get("message").and_then(Value::as_str).unwrap_or("已断开").to_string())
                .map_err(|e| e.to_string()),
                BtAction::Remove => post_json(
                    &format!("{BASE}/network/bluetooth/remove"),
                    &json!({ "address": &address }),
                    Duration::from_secs(14),
                )
                .map(|v| v.get("message").and_then(Value::as_str).unwrap_or("已忘记设备").to_string())
                .map_err(|e| e.to_string()),
            };
            // 无论成功失败都回读真实状态，确保列表与 BlueZ 一致
            let refreshed = fetch_json_timeout(&format!("{BASE}/network/bluetooth"), Duration::from_secs(6)).ok();
            let _ = w.ui_in_event_loop(move |ui| {
                if let Some(v) = refreshed {
                    apply_bluetooth_value(ui, &v);
                }
                let sys = ui.global::<Sys>();
                sys.set_bt_busy_addr("".into());
                match res {
                    Ok(msg) => {
                        tracing_or_log(&format!("蓝牙{}完成：{msg}", action.label()));
                        sys.set_bt_note(msg.into());
                    }
                    Err(e) => {
                        tracing_or_log(&format!("蓝牙{}失败：{e}", action.label()));
                        sys.set_bt_error(e.to_string().into());
                    }
                }
            });
        })
        .ok();
}

// ────────────────────────── GPS ──────────────────────────

// ────────────────────────── 热点 ──────────────────────────

fn start_hotspot_poll(w: &Weak<App>) {
    let generation = HOTSPOT_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    if DEMO.load(Ordering::SeqCst) {
        return;
    }
    let w = w.clone();
    std::thread::Builder::new()
        .name("hotspot-poll".into())
        .spawn(move || {
            loop {
                if HOTSPOT_GEN.load(Ordering::SeqCst) != generation
                    || !SETTINGS_VISIBLE.load(Ordering::SeqCst)
                    || SETTINGS_PAGE.load(Ordering::SeqCst) != 7
                    || !SCREEN_ON.load(Ordering::Relaxed)
                {
                    return;
                }
                if let Ok(v) = fetch_json_timeout(&format!("{BASE}/network/hotspot"), Duration::from_secs(6)) {
                    apply_hotspot(&w, &v);
                }
                for _ in 0..8 {
                    std::thread::sleep(Duration::from_millis(250));
                    if HOTSPOT_GEN.load(Ordering::SeqCst) != generation
                        || !SETTINGS_VISIBLE.load(Ordering::SeqCst)
                        || SETTINGS_PAGE.load(Ordering::SeqCst) != 7
                        || !SCREEN_ON.load(Ordering::Relaxed)
                    {
                        return;
                    }
                }
            }
        })
        .ok();
}

fn start_gps_poll(w: &Weak<App>) {
    let generation = GPS_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    if DEMO.load(Ordering::SeqCst) {
        return;
    }
    let w = w.clone();
    std::thread::Builder::new()
        .name("gps-poll".into())
        .spawn(move || {
            loop {
                if GPS_GEN.load(Ordering::SeqCst) != generation
                    || !SETTINGS_VISIBLE.load(Ordering::SeqCst)
                    || SETTINGS_PAGE.load(Ordering::SeqCst) != 6
                    || !SCREEN_ON.load(Ordering::Relaxed)
                {
                    return;
                }
                if let Ok(v) = fetch_json_timeout(&format!("{BASE}/network/gps"), Duration::from_secs(6)) {
                    apply_gps(&w, &v);
                }
                for _ in 0..8 {
                    std::thread::sleep(Duration::from_millis(250));
                    if GPS_GEN.load(Ordering::SeqCst) != generation
                        || !SETTINGS_VISIBLE.load(Ordering::SeqCst)
                        || SETTINGS_PAGE.load(Ordering::SeqCst) != 6
                        || !SCREEN_ON.load(Ordering::Relaxed)
                    {
                        return;
                    }
                }
            }
        })
        .ok();
}

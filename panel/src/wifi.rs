//! WiFi 操作页（设置页 → WiFi）的桥接层：扫描、连接、密码键盘状态。
//!
//! 线程模型：
//!   · UI 回调只翻转状态并启动工作线程，绝不在 UI 线程里跑 nmcli；
//!   · 扫描（约 3s）与连接（最长 ~45s DHCP 等待）各自独立线程，结果经
//!     `upgrade_in_event_loop` 回到 UI；
//!   · 扫描代次号（SCAN_GEN）保证「关页 / 重扫」后在途结果直接作废——这也
//!     是「只有打开 WiFi 页面才扫描」的兜底，不会出现关页后列表又被写回。
//!
//! 密码键盘同样只用 ASCII 可见字符（WPA 密码规范），由 Slint 侧按键回调把
//! 字符传进来，这里维护明文 / 掩码两套显示串。

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::Value;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel, Weak};

use crate::api::{fetch_json_timeout, post_json};
use crate::config::BASE;
use crate::poll::apply_wifi;
use crate::runtime::{UiInEventLoop, spawn_named, sync_model, tracing_or_log};
use crate::{App, Sys, Wifi, WifiRow};

/// 在途扫描代次：关页/重扫时自增，旧线程的结果直接丢弃。
static SCAN_GEN: AtomicU64 = AtomicU64::new(0);

const SCAN_TIMEOUT: Duration = Duration::from_secs(35);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(65);

/// 注册 WiFi 页面所有 UI 回调。
pub fn init(app: &App, weak: Weak<App>, demo: bool) {
    {
        let w = weak.clone();
        app.global::<Wifi>().on_open_wifi(move || open(&w, demo));
    }
    {
        let w = weak.clone();
        app.global::<Wifi>().on_close_wifi(move || close(&w));
    }
    {
        let w = weak.clone();
        app.global::<Wifi>().on_rescan(move || rescan(&w, demo));
    }
    {
        let w = weak.clone();
        app.global::<Wifi>().on_pick(move |ssid, security, saved, in_use| {
            pick(&w, ssid, security, saved, in_use, demo);
        });
    }
    {
        let w = weak.clone();
        app.global::<Wifi>().on_toggle_show(move || {
            let Some(ui) = w.upgrade() else { return };
            let g = ui.global::<Wifi>();
            let show = !g.get_pass_show();
            g.set_pass_show(show);
            let pass = g.get_password().to_string();
            g.set_pass_display(password_display(&pass, show).into());
        });
    }
    {
        let w = weak.clone();
        app.global::<Wifi>().on_submit(move || submit(&w, demo));
    }
    {
        let w = weak.clone();
        app.global::<Wifi>().on_cancel_pass(move || {
            let Some(ui) = w.upgrade() else { return };
            let g = ui.global::<Wifi>();
            if g.get_connecting() {
                return;
            }
            g.set_pass_view(false);
            g.set_error("".into());
            crate::keyboard::cancel(&ui);
            apply_password(&ui, "");
        });
    }
    {
        let w = weak.clone();
        app.global::<Wifi>().on_disconnect(move || disconnect(&w, demo));
    }
    {
        let w = weak.clone();
        app.global::<Wifi>().on_ask_forget(move || ask_forget(&w));
    }
    {
        let w = weak.clone();
        app.global::<Wifi>().on_cancel_forget(move || {
            if let Some(ui) = w.upgrade() {
                ui.global::<Wifi>().set_forget_confirm(false);
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<Wifi>().on_confirm_forget(move || confirm_forget(&w, demo));
    }
}

/// 密码串 → 明文（显示）或等长圆点（掩码）。
fn password_display(pass: &str, show: bool) -> String {
    if show { pass.to_string() } else { "•".repeat(pass.chars().count()) }
}

fn apply_password(ui: &App, pass: &str) {
    let g = ui.global::<Wifi>();
    g.set_password(pass.into());
    let show = g.get_pass_show();
    g.set_pass_display(password_display(pass, show).into());
}

/// 公共键盘（`keyboard.rs`）派发过来的字符：追加到密码串（仅 ASCII 可见字符 / 空格，最多 63）。
pub(crate) fn keyboard_char(w: &Weak<App>, ch: &str) {
    let Some(ui) = w.upgrade() else { return };
    let g = ui.global::<Wifi>();
    if g.get_connecting() {
        return;
    }
    if ch.is_empty() || !ch.chars().all(|c| c.is_ascii_graphic() || c == ' ') {
        return;
    }
    let mut pass = g.get_password().to_string();
    if pass.chars().count() >= 63 {
        return;
    }
    pass.push_str(ch);
    apply_password(&ui, &pass);
}

/// 公共键盘（`keyboard.rs`）派发过来的退格（含长按连发）。
pub(crate) fn keyboard_backspace(w: &Weak<App>) {
    let Some(ui) = w.upgrade() else { return };
    let g = ui.global::<Wifi>();
    if g.get_connecting() {
        return;
    }
    let mut chars: Vec<char> = g.get_password().chars().collect();
    chars.pop();
    let pass: String = chars.into_iter().collect();
    apply_password(&ui, &pass);
}

/// 公共键盘（`keyboard.rs`）派发过来的「清空」。
pub(crate) fn keyboard_clear(w: &Weak<App>) {
    let Some(ui) = w.upgrade() else { return };
    if ui.global::<Wifi>().get_connecting() {
        return;
    }
    apply_password(&ui, "");
}

/// 打开页面：只在此时触发一次扫描（设备上 nmcli --rescan yes，约 3s）。
fn open(w: &Weak<App>, demo: bool) {
    let Some(ui) = w.upgrade() else { return };
    let g = ui.global::<Wifi>();
    g.set_visible(true);
    g.set_pass_view(false);
    g.set_error("".into());
    g.set_managing(false);
    g.set_forget_confirm(false);
    g.set_manage_note("".into());
    g.set_current_bssid("".into());
    g.set_current_ip("".into());
    apply_password(&ui, "");

    if demo {
        g.set_scanning(false);
        g.set_aps(demo_rows());
        g.set_status("演示数据 · 6 个网络".into());
        g.set_current_connected(true);
        g.set_current_ssid("Home-5G".into());
        g.set_current_detail("5G · 信道44 · 866.7 Mbit/s".into());
        return;
    }

    g.set_scanning(true);
    g.set_status("正在扫描…".into());
    // 当前连接（/api/network/wifi 只是读 iw/nmcli 状态，不触发射频扫描）
    {
        let w2 = w.clone();
        std::thread::Builder::new().name("wifi-status".into()).spawn(move || refresh_current(&w2)).ok();
    }
    start_scan(w);
}

/// 关闭页面：代次自增让在途扫描作废；连接进行中不允许关闭（避免误以为已取消）。
fn close(w: &Weak<App>) {
    SCAN_GEN.fetch_add(1, Ordering::SeqCst);
    let Some(ui) = w.upgrade() else { return };
    let g = ui.global::<Wifi>();
    if g.get_connecting() || g.get_managing() {
        return;
    }
    g.set_visible(false);
    g.set_pass_view(false);
    g.set_scanning(false);
    g.set_forget_confirm(false);
    g.set_error("".into());
    g.set_manage_note("".into());
    crate::keyboard::cancel(&ui);
    apply_password(&ui, "");
}

fn rescan(w: &Weak<App>, demo: bool) {
    let Some(ui) = w.upgrade() else { return };
    let g = ui.global::<Wifi>();
    if g.get_scanning() || g.get_connecting() || g.get_managing() {
        return;
    }
    g.set_error("".into());
    if demo {
        g.set_status("演示数据 · 6 个网络".into());
        return;
    }
    g.set_scanning(true);
    g.set_status("正在扫描…".into());
    start_scan(w);
}

/// 启动一次扫描；结果回 UI 前再校验代次，关页/重扫后的旧结果直接丢。
fn start_scan(w: &Weak<App>) {
    let scan_gen = SCAN_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let w = w.clone();
    std::thread::Builder::new()
        .name("wifi-scan".into())
        .spawn(move || {
            let result = fetch_json_timeout(&format!("{BASE}/network/wifi/scan"), SCAN_TIMEOUT);
            if SCAN_GEN.load(Ordering::SeqCst) != scan_gen {
                return;
            }
            match result {
                Ok(v) => {
                    let rows = parse_rows(&v);
                    let n = rows.len();
                    w.ui_in_event_loop(move |ui| {
                        let g = ui.global::<Wifi>();
                        g.set_aps(sync_model(g.get_aps(), rows));
                        g.set_scanning(false);
                        g.set_status(format!("找到 {n} 个网络").into());
                        g.set_error("".into());
                    })
                    .ok();
                }
                Err(e) => {
                    tracing_or_log(&format!("WiFi 扫描失败：{e}"));
                    w.ui_in_event_loop(move |ui| {
                        let g = ui.global::<Wifi>();
                        g.set_scanning(false);
                        g.set_error(e.to_string().into());
                    })
                    .ok();
                }
            }
        })
        .ok();
}

/// 解析 `[{ssid,...}]` → Slint 模型。
fn parse_rows(v: &Value) -> Vec<WifiRow> {
    let Some(arr) = v.as_array() else { return Vec::new() };
    arr.iter()
        .map(|n| WifiRow {
            ssid: str_of(n, "ssid").into(),
            security: str_of(n, "security").into(),
            secure: bool_of(n, "secure"),
            signal: int_of(n, "signal"),
            band: str_of(n, "band").into(),
            channel: int_of(n, "channel"),
            in_use: bool_of(n, "in_use"),
            saved: bool_of(n, "saved"),
        })
        .collect()
}

fn str_of(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or_default().to_string()
}
fn int_of(v: &Value, k: &str) -> i32 {
    v.get(k).and_then(Value::as_i64).unwrap_or(0).clamp(i32::MIN as i64, i32::MAX as i64) as i32
}
fn bool_of(v: &Value, k: &str) -> bool {
    v.get(k).and_then(Value::as_bool).unwrap_or(false)
}

/// 刷新当前连接摘要（页面头部 + 底栏 WiFi 状态）。
fn refresh_current(w: &Weak<App>) {
    let Ok(v) = fetch_json_timeout(&format!("{BASE}/network/wifi"), Duration::from_secs(6)) else {
        return;
    };
    let connected = bool_of(&v, "connected");
    let ssid = str_of(&v, "ssid");
    let band = str_of(&v, "band");
    let channel = int_of(&v, "channel");
    let bitrate = str_of(&v, "bitrate");
    let detail = if connected { format!("{band} · 信道{channel} · {bitrate}") } else { String::new() };
    let bssid = if connected { str_of(&v, "bssid") } else { String::new() };
    apply_wifi(w, &v);
    w.ui_in_event_loop(move |ui| {
        let g = ui.global::<Wifi>();
        g.set_current_connected(connected);
        g.set_current_ssid(ssid.into());
        g.set_current_detail(detail.into());
        g.set_current_bssid(bssid.into());
        // IP 由主轮询回填到 Sys.ip，这里同步一份到 WiFi 页（关闭页面时清空）
        g.set_current_ip(if connected { ui.global::<Sys>().get_ip() } else { SharedString::new() });
    })
    .ok();
}

/// 把列表行的 in-use 标记重置为仅指定 SSID（None = 全部未连接）。
fn mark_in_use(w: &Weak<App>, ssid: Option<String>) {
    w.ui_in_event_loop(move |ui| {
        let g = ui.global::<Wifi>();
        let current = g.get_aps();
        let rows: Vec<WifiRow> = current
            .iter()
            .map(|mut row| {
                row.in_use = ssid.as_deref().is_some_and(|s| row.ssid.as_str() == s);
                row
            })
            .collect();
        g.set_aps(sync_model(current, rows));
    })
    .ok();
}

/// 忘记网络成功后清理模型里的 saved / in-use 标记。
fn mark_forgotten(w: &Weak<App>, ssid: String) {
    w.ui_in_event_loop(move |ui| {
        let g = ui.global::<Wifi>();
        let current = g.get_aps();
        let rows: Vec<WifiRow> = current
            .iter()
            .map(|mut row| {
                if row.ssid.as_str() == ssid.as_str() {
                    row.saved = false;
                    row.in_use = false;
                }
                row
            })
            .collect();
        g.set_aps(sync_model(current, rows));
    })
    .ok();
}

/// 断开当前 WiFi 连接（POST /api/network/wifi/disconnect）。
fn disconnect(w: &Weak<App>, demo: bool) {
    let Some(ui) = w.upgrade() else { return };
    let g = ui.global::<Wifi>();
    if g.get_connecting() || g.get_managing() || g.get_scanning() || !g.get_current_connected() {
        return;
    }
    g.set_managing(true);
    g.set_error("".into());
    g.set_status("正在断开 WiFi…".into());
    tracing_or_log("WiFi 管理 → 断开当前连接");

    if demo {
        let w = w.clone();
        spawn_named("wifi-disconnect", move || {
            std::thread::sleep(Duration::from_millis(350));
            w.ui_in_event_loop(move |ui| {
                let g = ui.global::<Wifi>();
                g.set_managing(false);
                g.set_current_connected(false);
                g.set_current_ssid("".into());
                g.set_current_detail("".into());
                g.set_current_bssid("".into());
                g.set_current_ip("".into());
                g.set_status("已断开当前网络（演示）".into());
            })
            .ok();
            mark_in_use(&w, None);
        });
        return;
    }

    let w2 = w.clone();
    std::thread::Builder::new()
        .name("wifi-disconnect".into())
        .spawn(move || {
            let res = post_json(
                &format!("{BASE}/network/wifi/disconnect"),
                &serde_json::json!({}),
                Duration::from_secs(20),
            );
            let _ = w2.ui_in_event_loop(move |ui| {
                let g = ui.global::<Wifi>();
                g.set_managing(false);
                match res {
                    Ok(v) => {
                        let msg = str_of(&v, "message");
                        let msg = if msg.is_empty() { "已断开 WiFi".to_string() } else { msg };
                        tracing_or_log(&format!("WiFi 断开成功：{msg}"));
                        g.set_status(msg.into());
                    }
                    Err(e) => {
                        tracing_or_log(&format!("WiFi 断开失败：{e}"));
                        g.set_error(e.to_string().into());
                    }
                }
            });
            refresh_current(&w2);
            mark_in_use(&w2, None);
        })
        .ok();
}

fn ask_forget(w: &Weak<App>) {
    let Some(ui) = w.upgrade() else { return };
    let g = ui.global::<Wifi>();
    if g.get_connecting() || g.get_managing() || g.get_scanning() || !g.get_current_connected() {
        return;
    }
    g.set_error("".into());
    g.set_forget_confirm(true);
}

/// 忘记当前 SSID 的已保存配置（POST /api/network/wifi/forget）。
fn confirm_forget(w: &Weak<App>, demo: bool) {
    let Some(ui) = w.upgrade() else { return };
    let g = ui.global::<Wifi>();
    let ssid = g.get_current_ssid().to_string();
    g.set_forget_confirm(false);
    if ssid.is_empty() || g.get_connecting() || g.get_managing() {
        return;
    }
    g.set_managing(true);
    g.set_error("".into());
    g.set_status(format!("正在忘记 {ssid}…").into());
    tracing_or_log(&format!("WiFi 管理 → 忘记网络 {ssid}"));

    if demo {
        let w = w.clone();
        let ssid2 = ssid.clone();
        spawn_named("wifi-forget", move || {
            std::thread::sleep(Duration::from_millis(350));
            w.ui_in_event_loop(move |ui| {
                let g = ui.global::<Wifi>();
                g.set_managing(false);
                g.set_current_connected(false);
                g.set_current_ssid("".into());
                g.set_current_detail("".into());
                g.set_current_bssid("".into());
                g.set_current_ip("".into());
                g.set_status(format!("已忘记 {ssid}（演示）").into());
            })
            .ok();
            mark_in_use(&w, None);
            mark_forgotten(&w, ssid2);
        });
        return;
    }

    let w2 = w.clone();
    std::thread::Builder::new()
        .name("wifi-forget".into())
        .spawn(move || {
            let res = post_json(
                &format!("{BASE}/network/wifi/forget"),
                &serde_json::json!({ "ssid": &ssid }),
                Duration::from_secs(20),
            );
            let ssid_ui = ssid.clone();
            let _ = w2.ui_in_event_loop(move |ui| {
                let g = ui.global::<Wifi>();
                g.set_managing(false);
                match res {
                    Ok(v) => {
                        let msg = str_of(&v, "message");
                        let msg = if msg.is_empty() { format!("已忘记 {ssid_ui}") } else { msg };
                        tracing_or_log(&format!("WiFi 忘记成功：{msg}"));
                        g.set_status(msg.into());
                    }
                    Err(e) => {
                        tracing_or_log(&format!("WiFi 忘记失败：{e}"));
                        g.set_error(e.to_string().into());
                    }
                }
            });
            refresh_current(&w2);
            mark_in_use(&w2, None);
            mark_forgotten(&w2, ssid);
        })
        .ok();
}

/// 点选一个网络：已连接仅提示；开放网络直接连；加密网络切到密码视图。
fn pick(w: &Weak<App>, ssid: SharedString, security: SharedString, saved: bool, in_use: bool, demo: bool) {
    let Some(ui) = w.upgrade() else { return };
    let g = ui.global::<Wifi>();
    if g.get_connecting() {
        return;
    }
    if in_use {
        g.set_status(format!("{ssid} 已连接").into());
        return;
    }
    g.set_error("".into());
    let secure = !security.trim().is_empty();
    if !secure {
        start_connect(w, ssid.to_string(), String::new(), demo);
        return;
    }
    g.set_pass_view(true);
    g.set_sel_ssid(ssid);
    g.set_sel_security(security);
    g.set_sel_saved(saved);
    g.set_pass_show(false);
    apply_password(&ui, "");
    crate::keyboard::reset(&ui, crate::keyboard::Variant::Password);
}

fn submit(w: &Weak<App>, demo: bool) {
    let Some(ui) = w.upgrade() else { return };
    let g = ui.global::<Wifi>();
    if g.get_connecting() {
        return;
    }
    let ssid = g.get_sel_ssid().to_string();
    if ssid.is_empty() {
        return;
    }
    let pass = g.get_password().to_string();
    if pass.is_empty() && !g.get_sel_saved() {
        g.set_error("请输入密码；已保存过密码的网络可留空直接连接".into());
        return;
    }
    g.set_error("".into());
    start_connect(w, ssid, pass, demo);
}

/// 连接线程：nmcli 最多等 45s（DHCP），HTTP 超时 65s。
fn start_connect(w: &Weak<App>, ssid: String, password: String, demo: bool) {
    let Some(ui) = w.upgrade() else { return };
    let g = ui.global::<Wifi>();
    g.set_connecting(true);
    g.set_error("".into());
    g.set_status(format!("正在连接 {ssid}…").into());
    crate::keyboard::cancel(&ui);

    if demo {
        let w = w.clone();
        spawn_named("wifi-connect", move || {
            std::thread::sleep(Duration::from_secs(1));
            w.ui_in_event_loop(move |ui| {
                let g = ui.global::<Wifi>();
                g.set_connecting(false);
                g.set_pass_view(false);
                g.set_status(format!("已连接 {ssid}（演示）").into());
                crate::keyboard::cancel(ui);
                apply_password(ui, "");
            })
            .ok();
        });
        return;
    }

    let w = w.clone();
    std::thread::Builder::new()
        .name("wifi-connect".into())
        .spawn(move || {
            let body = serde_json::json!({ "ssid": ssid, "password": password });
            match post_json(&format!("{BASE}/network/wifi/connect"), &body, CONNECT_TIMEOUT) {
                Ok(v) => {
                    let msg = str_of(&v, "message");
                    let msg = if msg.is_empty() { format!("已连接到 {ssid}") } else { msg };
                    tracing_or_log(&format!("WiFi 连接成功：{msg}"));
                    let done = msg.clone();
                    w.ui_in_event_loop(move |ui| {
                        let g = ui.global::<Wifi>();
                        g.set_connecting(false);
                        g.set_pass_view(false);
                        g.set_status(done.into());
                        crate::keyboard::cancel(ui);
                        apply_password(ui, "");
                    })
                    .ok();
                    // 同步底栏状态 + 列表里的「已连接」标记（不再触发一次射频扫描）
                    refresh_current(&w);
                    mark_connected(&w, &ssid);
                }
                Err(e) => {
                    tracing_or_log(&format!("WiFi 连接失败：{e}"));
                    w.ui_in_event_loop(move |ui| {
                        let g = ui.global::<Wifi>();
                        g.set_connecting(false);
                        g.set_error(e.to_string().into());
                    })
                    .ok();
                }
            }
        })
        .ok();
}

/// 连接成功后只改模型里的 in-use 标记，避免为了刷新状态再扫一次。
fn mark_connected(w: &Weak<App>, ssid: &str) {
    let ssid = ssid.to_string();
    w.ui_in_event_loop(move |ui| {
        let g = ui.global::<Wifi>();
        let current = g.get_aps();
        let rows: Vec<WifiRow> = current
            .iter()
            .map(|mut row| {
                row.in_use = row.ssid.as_str() == ssid.as_str();
                row
            })
            .collect();
        g.set_aps(sync_model(current, rows));
    })
    .ok();
}

fn demo_rows() -> ModelRc<WifiRow> {
    let rows = vec![
        WifiRow {
            ssid: "Home-5G".into(),
            security: "WPA2 WPA3".into(),
            secure: true,
            signal: 100,
            band: "5G".into(),
            channel: 44,
            in_use: true,
            saved: true,
        },
        WifiRow {
            ssid: "XM_MX".into(),
            security: "WPA2".into(),
            secure: true,
            signal: 72,
            band: "5G".into(),
            channel: 44,
            in_use: false,
            saved: false,
        },
        WifiRow {
            ssid: "Xiaomi_1343".into(),
            security: "WPA2".into(),
            secure: true,
            signal: 54,
            band: "2.4G".into(),
            channel: 6,
            in_use: false,
            saved: false,
        },
        WifiRow {
            ssid: "TP-LINK_C147".into(),
            security: "WPA1 WPA2".into(),
            secure: true,
            signal: 38,
            band: "2.4G".into(),
            channel: 11,
            in_use: false,
            saved: false,
        },
        WifiRow {
            ssid: "QHY".into(),
            security: "".into(),
            secure: false,
            signal: 30,
            band: "2.4G".into(),
            channel: 6,
            in_use: false,
            saved: false,
        },
        WifiRow {
            ssid: "guest".into(),
            security: "WPA2".into(),
            secure: true,
            signal: 18,
            band: "2.4G".into(),
            channel: 1,
            in_use: false,
            saved: true,
        },
    ];
    ModelRc::new(VecModel::from(rows))
}

//! 面板启动与页面装配。
//!
//! 仅负责：环境变量/后端选择、初始化设置与主题、注册各页面回调和后台线程。
//! 具体业务分别位于 `api` / `clock` / `poll` / `wifi` / `vpn` 等模块，
//! 抽屉 App 统一放在 `apps/` 下（见 `apps::PanelApp` 接口与注册表）。

use std::time::Duration;

use slint::ComponentHandle;

use crate::api::{fetch_json, jf, post_bluetooth, post_brightness, post_gps, post_hotspot, post_power};
use crate::clock::{spawn_weather_feed, tick_clock};
use crate::config::{BASE, MACOS_TEXT_NUDGE, MIN_BRIGHTNESS};
use crate::poll::{apply_bluetooth, apply_gps, apply_hotspot, spawn_system_poller, spawn_token_poller, spawn_token_ws};
use crate::runtime::{
    UiInEventLoop, begin_ui_transition, init_logging, spawn_named, spawn_screen_watch, tracing_or_log,
};
use crate::startup::{preset_touch_matrix, spawn_transition_splash, wait_for_splash_handoff};
use crate::{App, Sys, Theme, Ui, Vpn, Wifi};
use crate::{apps, demo, haptic, keyboard, volume, vpn, wifi};

/// 启动面板主循环；初始化失败时记录错误并以非零状态退出。
pub fn run() {
    init_logging();
    if let Err(e) = run_inner() {
        tracing::error!(target: "panel", "面板启动失败：{e}");
        eprintln!("[panel] 启动失败：{e}");
        std::process::exit(1);
    }
}

fn run_inner() -> Result<(), String> {
    // 设置库：服务端通常已经创建并迁移过；面板也自带一次初始化，保证
    // 服务端未就绪时首帧仍有默认值（失败时 global() 回落内存库，只影响持久化）。
    if let Err(e) = device_monitor_settings::init(&device_monitor_settings::db_path()) {
        tracing::warn!(target: "panel", "设置库初始化失败，使用内存默认值（不持久化）：{e}");
    }

    // linuxkms 后端在初始化时读环境变量；edition 2024 中 set_var 是 unsafe，
    // 此处尚无其他线程，设置是安全的。
    #[cfg(not(target_os = "macos"))]
    unsafe {
        // LinuxKMS 只编入 Skia Vulkan 渲染器（GLES/femtovg 已移除）
        std::env::set_var("SLINT_BACKEND", "linuxkms-skia-vulkan");
        if std::env::var_os("SLINT_SCALE_FACTOR").is_none() {
            std::env::set_var("SLINT_SCALE_FACTOR", "2");
        }
        if std::env::var_os("SLINT_KMS_ROTATION").is_none() {
            std::env::set_var("SLINT_KMS_ROTATION", "0");
        }
    }

    let demo = std::env::args().any(|a| a == "--demo");
    let page_arg = std::env::args()
        .position(|a| a == "--page")
        .and_then(|i| std::env::args().nth(i + 1))
        .and_then(|v| v.parse::<i32>().ok())
        .unwrap_or(0);

    // ── 屏幕方向（固定竖屏；反转 = 设置页写 settings 后退出、启动器重拉）──
    let stored = device_monitor_settings::global();
    let flip = stored.flip();
    {
        // 后端在 app.run() 时才读该 env，此处覆盖启动器给的值（同一套设置同一套算法，结果一致）
        let rot = stored.effective_rotation();
        unsafe { std::env::set_var("SLINT_KMS_ROTATION", rot.to_string()) };
        tracing::info!(target: "panel", "竖屏模式（SLINT_KMS_ROTATION={rot}）");
        if flip {
            tracing::info!(target: "panel", "屏幕反转开启（SLINT_KMS_ROTATION={rot}）");
        }
    }

    // splash 交接（无 splash 时零开销）：必须在 App::new/后端打开 card0 之前
    wait_for_splash_handoff();

    let app = App::new().map_err(|e| format!("无法创建 Slint 组件（检查字体/后端依赖）：{e}"))?;
    let weak = app.as_weak();
    app.global::<Ui>().set_flip(flip);
    app.global::<Ui>().set_panel_version(env!("CARGO_PKG_VERSION").into());

    // 轻震反馈：公共键盘按键按下时触发（面板进程内直驱 spmi_haptics）
    haptic::init();
    keyboard::init(&app, weak.clone());

    // 字体与文字垂直居中补偿：.slint 里的默认值即设备值（Noto Sans CJK SC）；
    // macOS 预览字体不同（苹方），行盒度量随之不同，这里按苹方重新校准。
    // PANEL_FONT_BODY / PANEL_FONT_MONO / PANEL_TEXT_NUDGE 可现场覆盖，便于逐像素校准。
    {
        let theme = app.global::<Theme>();
        if cfg!(target_os = "macos") {
            theme.set_font_body("PingFang SC".into());
            theme.set_font_mono("Menlo".into());
            theme.set_text_nudge(MACOS_TEXT_NUDGE);
        }
        if let Ok(v) = std::env::var("PANEL_FONT_BODY") {
            theme.set_font_body(v.into());
        }
        if let Ok(v) = std::env::var("PANEL_FONT_MONO") {
            theme.set_font_mono(v.into());
        }
        if let Some(px) = std::env::var("PANEL_TEXT_NUDGE").ok().and_then(|v| v.parse::<f32>().ok()) {
            theme.set_text_nudge(px);
        }
    }

    // 主题持久化（settings 表 display.theme）
    let dark = device_monitor_settings::global().theme_is_dark();
    app.global::<Theme>().set_dark(dark);
    app.global::<Ui>().set_page(page_arg.clamp(0, 2));
    {
        let w = weak.clone();
        app.global::<Ui>().on_toggle_theme(move || {
            let Some(ui) = w.upgrade() else { return };
            let theme = ui.global::<Theme>();
            let dark = !theme.get_dark();
            theme.set_dark(dark);
            let _ = device_monitor_settings::global().set_theme_dark(dark);
        });
    }
    // 翻页动画开始：动画（520ms）期间挂起后台 UI 更新，结束后一次性补最新数据。
    {
        let w = weak.clone();
        app.global::<Ui>().on_page_changed(move || {
            if let Some(ui) = w.upgrade() {
                tracing_or_log(&format!("翻页 → {}", ui.global::<Ui>().get_page()));
            }
            begin_ui_transition(&w);
        });
    }

    // 设置页屏幕反转：写 settings 后退出（启动器按 0↔180 重拉，
    // KMS 旋转与触摸矩阵都会跟着翻 180°）；demo 预览无 DRM，仅热切换状态便于看 UI。
    {
        let w = weak.clone();
        app.global::<Ui>().on_set_flip(move |f: bool| {
            if demo {
                if let Some(ui) = w.upgrade() {
                    ui.global::<Ui>().set_flip(f);
                }
                return;
            }
            if f == flip {
                return;
            }
            let _ = device_monitor_settings::global().set_flip(f);
            tracing_or_log(&format!("设置页切换屏幕反转 → {f}，退出由启动器按新方向拉起"));
            // ── B 档：先把目标方向的触摸矩阵预写好（异步），再拉起过渡 splash，
            //    然后才退出 —— splash 会在本进程退出瞬间接住 DRM 显示灰色画面。──
            spawn_transition_splash();
            preset_touch_matrix(f);
            std::process::exit(0);
        });
    }

    // 设置页亮度滑块：拖动期间只改 UI（滑块立即跟手），数值交给 brightness 线程
    // 归并后 POST；demo 预览没有 API，不建线程也不落盘。
    {
        let tx = if demo { None } else { Some(spawn_brightness_worker()) };
        // 亮度记忆：背光驱动重启后回到默认值，把上次下发成功的值补回去；
        // 同时用它当滑块初值，免得启动后到 4s 轮询首次回填之间有 2 秒占位值。
        let saved = device_monitor_settings::global().brightness();
        if let (Some(tx), Some(v)) = (&tx, saved) {
            let _ = tx.send(v);
        }
        if let Some(v) = saved {
            let ui = app.global::<Ui>();
            ui.set_brightness(v as f32);
            ui.set_brightness_text(format!("{v}%").into());
        }
        let w = weak.clone();
        app.global::<Ui>().on_set_brightness(move |p: f32| {
            let pct = p.clamp(MIN_BRIGHTNESS as f32, 100.0);
            if let Some(ui) = w.upgrade() {
                let ui = ui.global::<Ui>();
                // 回写一次：把下限钳位反映到滑块位置（拖到 1% 会弹回 2%）
                ui.set_brightness(pct);
                ui.set_brightness_text(format!("{}%", pct.round() as u32).into());
            }
            if let Some(tx) = &tx {
                let _ = tx.send(pct.round() as u32);
            }
        });
    }

    // 设置页蓝牙开关：工作线程下发，按钮切「切换中…」防重复提交；
    // 成功后重新拉一次 /network/bluetooth 回填真实状态，失败把错误显示在卡片脚注。
    {
        let w = weak.clone();
        app.global::<Ui>().on_set_bluetooth(move |enabled: bool| {
            let Some(ui) = w.upgrade() else { return };
            {
                let sys = ui.global::<Sys>();
                if sys.get_bt_busy() {
                    return;
                }
                sys.set_bt_busy(true);
                sys.set_bt_error("".into());
            }
            let w = w.clone();
            spawn_named("bt-toggle", move || {
                if demo {
                    // 演示：API 不存在，本地翻转供预览
                    std::thread::sleep(Duration::from_millis(350));
                    w.ui_in_event_loop(move |ui| {
                        let sys = ui.global::<Sys>();
                        sys.set_bt_on(enabled);
                        sys.set_bt_busy(false);
                        sys.set_bt(if enabled { "蓝牙 开（演示）" } else { "蓝牙 关（演示）" }.into());
                    })
                    .ok();
                    return;
                }
                match post_bluetooth(enabled) {
                    Ok(()) => {
                        if let Ok(v) = fetch_json(&format!("{BASE}/network/bluetooth")) {
                            apply_bluetooth(&w, &v);
                        }
                        w.ui_in_event_loop(move |ui| {
                            let sys = ui.global::<Sys>();
                            sys.set_bt_on(enabled);
                            sys.set_bt_busy(false);
                        })
                        .ok();
                    }
                    Err(e) => {
                        tracing_or_log(&format!("蓝牙切换失败：{e}"));
                        w.ui_in_event_loop(move |ui| {
                            let sys = ui.global::<Sys>();
                            sys.set_bt_busy(false);
                            sys.set_bt_error(e.to_string().into());
                        })
                        .ok();
                    }
                }
            });
        });
    }

    // 设置页 GPS 开关：与蓝牙同款交互——工作线程下发，按钮切「切换中…」防重复提交；
    // 成功后重新拉一次 /network/gps 回填真实状态，失败把错误显示在卡片脚注。
    {
        let w = weak.clone();
        app.global::<Ui>().on_set_gps(move |enabled: bool| {
            let Some(ui) = w.upgrade() else { return };
            {
                let sys = ui.global::<Sys>();
                if sys.get_gps_busy() {
                    return;
                }
                sys.set_gps_busy(true);
                sys.set_gps_error("".into());
            }
            let w = w.clone();
            spawn_named("gps-toggle", move || {
                if demo {
                    // 演示：API 不存在，本地翻转供预览
                    std::thread::sleep(Duration::from_millis(350));
                    w.ui_in_event_loop(move |ui| {
                        let sys = ui.global::<Sys>();
                        sys.set_gps_on(enabled);
                        sys.set_gps_busy(false);
                        sys.set_gps_fix(if enabled { "搜星中" } else { "" }.into());
                    })
                    .ok();
                    return;
                }
                match post_gps(enabled) {
                    Ok(()) => {
                        if let Ok(v) = fetch_json(&format!("{BASE}/network/gps")) {
                            apply_gps(&w, &v);
                        }
                        w.ui_in_event_loop(move |ui| {
                            let sys = ui.global::<Sys>();
                            sys.set_gps_on(enabled);
                            sys.set_gps_busy(false);
                        })
                        .ok();
                    }
                    Err(e) => {
                        tracing_or_log(&format!("GPS 切换失败：{e}"));
                        w.ui_in_event_loop(move |ui| {
                            let sys = ui.global::<Sys>();
                            sys.set_gps_busy(false);
                            sys.set_gps_error(e.to_string().into());
                        })
                        .ok();
                    }
                }
            });
        });
    }

    // 设置页热点开关：与 GPS 同款交互——工作线程下发，成功后重新拉一次
    // /network/hotspot 回填真实状态；失败（如上游信道不是 149）把服务端原文显示在卡片脚注。
    {
        let w = weak.clone();
        app.global::<Ui>().on_set_hotspot(move |enabled: bool| {
            let Some(ui) = w.upgrade() else { return };
            {
                let sys = ui.global::<Sys>();
                if sys.get_hotspot_busy() {
                    return;
                }
                sys.set_hotspot_busy(true);
                sys.set_hotspot_error("".into());
            }
            let w = w.clone();
            spawn_named("hotspot-toggle", move || {
                if demo {
                    // 演示：API 不存在，本地翻转供预览
                    std::thread::sleep(Duration::from_millis(350));
                    w.ui_in_event_loop(move |ui| {
                        let sys = ui.global::<Sys>();
                        sys.set_hotspot_on(enabled);
                        sys.set_hotspot_busy(false);
                        sys.set_hotspot_state(if enabled { "运行中" } else { "已停止" }.into());
                    })
                    .ok();
                    return;
                }
                match post_hotspot(enabled) {
                    Ok(()) => {
                        if let Ok(v) = fetch_json(&format!("{BASE}/network/hotspot")) {
                            apply_hotspot(&w, &v);
                        }
                        w.ui_in_event_loop(move |ui| {
                            ui.global::<Sys>().set_hotspot_busy(false);
                        })
                        .ok();
                    }
                    Err(e) => {
                        tracing_or_log(&format!("热点切换失败：{e}"));
                        // 失败也回读一次真实状态（例如服务处于自动重启）
                        if let Ok(v) = fetch_json(&format!("{BASE}/network/hotspot")) {
                            apply_hotspot(&w, &v);
                        }
                        w.ui_in_event_loop(move |ui| {
                            let sys = ui.global::<Sys>();
                            sys.set_hotspot_busy(false);
                            sys.set_hotspot_error(e.to_string().into());
                        })
                        .ok();
                    }
                }
            });
        });
    }

    // 设置页电源按钮：确认层点「确认」后才走到这里。
    // HTTP 放到工作线程，避免请求超时把 UI 卡住；失败时保留确认层并显示错误。
    {
        let w = weak.clone();
        app.global::<Ui>().on_power_confirm(move |action: slint::SharedString| {
            let action = action.to_string();
            if action != "reboot" && action != "poweroff" {
                return;
            }
            tracing_or_log(&format!("设置页电源操作确认 → {action}"));
            let w = w.clone();
            spawn_named("power-confirm", move || {
                if let Err(e) = post_power(&action) {
                    tracing_or_log(&format!("电源操作 {action} 下发失败：{e}"));
                    w.ui_in_event_loop(move |ui| {
                        let ui = ui.global::<Ui>();
                        ui.set_power_busy(false);
                        ui.set_power_error(e.to_string().into());
                    })
                    .ok();
                }
            });
        });
    }

    // 秒级时钟 + 时间进度 + 日出相位 + 世界时钟（子进程 30s 缓存）
    let timer = slint::Timer::default();
    {
        let w = weak.clone();
        timer.start(slint::TimerMode::Repeated, Duration::from_secs(1), move || {
            tick_clock(&w);
        });
    }

    // 设置页 WiFi 操作页：扫描/连接/密码键盘（demo 下用合成列表）
    wifi::init(&app, weak.clone(), demo);
    // 预览辅助：`--demo --wifi` 直接打开 WiFi 覆盖层（真机上无效果）
    if demo && std::env::args().any(|a| a == "--wifi") {
        app.global::<Wifi>().invoke_open_wifi();
    }

    // VPN 行 → 代理节点弹窗：运行模式 + 节点列表（demo 下用合成列表）
    vpn::init(&app, weak.clone(), demo);
    // 预览辅助：`--demo --vpn` 直接打开代理弹窗（真机上无效果）
    if demo && std::env::args().any(|a| a == "--vpn") {
        app.global::<Vpn>().invoke_open_vpn();
    }

    // 抽屉 App 统一注册：初始化各 App 回调、功能抽屉、演示直达（--<app-id>）与物理键盘分发
    apps::init(&app, weak.clone(), demo);

    // 预览辅助：`--demo --volume-hud [percent]` 常显音量浮窗（真机上无效果）
    if demo {
        let args: Vec<String> = std::env::args().collect();
        if let Some(i) = args.iter().position(|a| a == "--volume-hud") {
            let pct = args.get(i + 1).and_then(|v| v.parse::<u32>().ok()).unwrap_or(62).min(100);
            volume::show_preview(&app, pct, pct == 0);
        }
    }

    if demo {
        demo::spawn_demo(weak.clone());
    } else {
        volume::init(weak.clone());
        spawn_screen_watch(weak.clone());
        spawn_system_poller(weak.clone());
        spawn_token_poller(weak.clone());
        spawn_token_ws(weak.clone());
        spawn_weather_feed(weak.clone());
    }

    // 启动即拉一次刷新间隔设置（仅用于展示）
    {
        let w = weak.clone();
        spawn_named("refresh-settings", move || {
            if let Ok(v) = fetch_json(&format!("{BASE}/system/refresh")) {
                let secs = jf(&v, "refresh_secs") as i32;
                w.ui_in_event_loop(move |ui| {
                    ui.global::<Sys>().set_refresh_secs(secs);
                })
                .ok();
            }
        });
    }

    app.run().map_err(|e| format!("Slint 事件循环异常：{e}"))?;
    Ok(())
}

fn spawn_brightness_worker() -> std::sync::mpsc::Sender<u32> {
    let (tx, rx) = std::sync::mpsc::channel::<u32>();
    spawn_named("brightness", move || {
        while let Ok(first) = rx.recv() {
            let mut pct = first;
            while let Ok(v) = rx.recv_timeout(Duration::from_millis(50)) {
                pct = v;
            }
            match post_brightness(pct) {
                Ok(()) => {
                    let _ = device_monitor_settings::global().set_brightness(pct);
                    tracing_or_log(&format!("设置页亮度 → {pct}%"));
                }
                Err(e) => tracing_or_log(&format!("亮度 {pct}% 下发失败：{e}")),
            }
        }
    });
    tx
}

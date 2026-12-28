//! macOS 预览模式（`--demo`）：合成数据驱动全部页面，不访问本机 API。

use std::collections::VecDeque;
use std::time::Duration;

use serde_json::{Value, json};
use slint::{ComponentHandle, Weak};

use crate::config::{HIST_BARS, TPS_H, TPS_POINTS, TPS_W};
use crate::format::polyline;
use crate::poll::{
    apply_alerts, apply_bluetooth, apply_disk, apply_gps, apply_hardware, apply_hotspot, apply_overview, apply_process,
    apply_services, apply_sys_info, apply_token, apply_wifi, set_ws_ok,
};
use crate::runtime::{UiInEventLoop, spawn_named};
use crate::{App, Clk, Tok};

// ────────────────────────── demo 模式（macOS 预览） ──────────────────────────

pub(crate) fn spawn_demo(w: Weak<App>) {
    // 设置页「系统」卡的静态信息（预览用，真机由 /system/info 填充）
    apply_sys_info(
        &w,
        &json!({
            "os_pretty": "Ubuntu 26.04 LTS",
            "os_name": "Ubuntu",
            "kernel": "7.1.0-rc1-sdm845-otg",
            "arch": "aarch64",
            "model": "Xiaomi Mi MIX 3",
        }),
    );
    // 设置页「热点」子页（静态一次；演示下开关在 app.rs 本地翻转）
    apply_hotspot(
        &w,
        &json!({
            "enabled": true,
            "active": true,
            "state": "active",
            "ssid": "ubuntu_net",
            "password": "demo-password",
            "channel": "149",
            "iface": "ap0",
            "ip": "10.42.0.1/24",
            "clients": [
                {"ip": "10.42.0.94", "mac": "1e:02:a5:68:89:78", "hostname": "iPhone"},
            ],
            "hint": "",
        }),
    );
    // 系统侧：每 2s 生成一份合成 overview
    {
        let w = w.clone();
        spawn_named("demo-system", move || {
            let mut t = 0f64;
            loop {
                let cpu = 28.0 + 22.0 * (t * 0.9).sin() + 6.0 * (t * 3.1).sin();
                let cores: Vec<Value> = (0..8)
                    .map(|i| {
                        json!({
                            "id": i,
                            "usage": (cpu * (0.6 + 0.1 * i as f64)).clamp(1.0, 99.0),
                            "frequency_mhz": (1400.0 + 1200.0 * (t * 0.4 + i as f64).sin()) as i64,
                        })
                    })
                    .collect();
                let thermal: Vec<Value> = ["cpu0", "cpu4", "gpu-top", "qcom-battery", "cpu7", "gpu-bottom"]
                    .iter()
                    .enumerate()
                    .map(|(i, n)| {
                        json!({
                            "name": format!("{n}-thermal"),
                            "temp_celsius": 38.0 + 12.0 * (t * 0.5 + i as f64 * 0.7).sin(),
                        })
                    })
                    .collect();
                let net_rx = 300_000.0 * (1.0 + (t * 1.3).sin()).max(0.1);
                let ov = json!({
                    "cpu": {"overall_usage": cpu, "cores": cores},
                    "memory": {"usage_percent": 61.0 + 5.0 * (t * 0.3).sin(), "used_mb": 3780, "total_mb": 5888,
                               "available_mb": 1980, "swap_used_mb": 120, "swap_total_mb": 2048},
                    "thermal": thermal,
                    "battery": {"capacity": 43, "display_capacity_pct": 43, "status": "Discharging",
                                "charge_source": "none", "charge_label": "未充电",
                                "voltage_v": 3.92, "current_ma": -812.0, "power_w": 3.18,
                                "temp_celsius": 31.5, "time_left_min": 386,
                                "effective_max_pct": 99, "health_percent": 65.5,
                                "capacity_mah": 1780.0, "is_degraded": true, "at_charge_limit": false},
                    "network": [{"name": "wlan0", "is_up": true, "ip_addresses": ["192.168.31.23"],
                                 "rx_bytes": (t * 900_000.0) as u64, "tx_bytes": (t * 120_000.0) as u64}],
                    "mihomo": {"available": true, "tun_enabled": true, "mode": "rule",
                               "root_group": "Proxy", "active_group": "自动选择",
                               "selection": "auto", "selection_label": "自动选择",
                               "active_proxy": "🇸🇬 新加坡 01 · iec.cloudflare.com", "connection_count": 18,
                               "download_total": 1024.0*1024.0*1024.0*31.0, "upload_total": 1024.0*1024.0*512.0},
                    "process_count": 239,
                    "uptime": 86_400 * 3 + 52_000,
                    "load_avg": [cpu / 40.0, cpu / 55.0, cpu / 70.0],
                    "timestamp": chrono::Utc::now().timestamp(),
                });
                let rx = net_rx * (0.9 + 0.2 * (t * 2.2).sin());
                let tx = 40_000.0 + 30_000.0 * (t * 1.7).sin();
                let hist = demo_hist(t, 1.0);
                let mem_hist = demo_hist(t * 0.4, 0.12);
                apply_overview(&w, &ov, "192.168.31.23", rx, tx, &hist, &mem_hist);

                let hw = json!({
                    "gpu": {"cur_freq_mhz": (305.0 + 500.0 * (t * 0.8).sin().abs()) as i64,
                            "min_freq_mhz": 305, "max_freq_mhz": 845, "governor": "schedutil", "suspended": false},
                    "charging": {"charger_online": false, "charge_source": "none", "charge_label": "未充电",
                                 "wireless_charging": false, "protocol_label": "", "charger_voltage_uv": 0,
                                 "charger_current_ua": 0, "current_max_ua": 1_500_000},
                    "brightness": {"percent": 42},
                });
                apply_hardware(&w, &hw);
                apply_disk(
                    &w,
                    &json!([{"mount": "/", "usage_percent": 62.4, "used_mb": 45_600,
                                        "total_mb": 96_000, "fstype": "ext4", "inode_percent": 4.1}]),
                );
                apply_wifi(
                    &w,
                    &json!({"connected": true, "ssid": "Home-5G", "signal_dbm": -52,
                                       "band": "5GHz", "channel": 44, "bitrate": "866.7 Mbit/s"}),
                );
                apply_bluetooth(
                    &w,
                    &json!({
                        "powered": true,
                        "name": "ubuntu-perseus",
                        "address": "B6:A1:86:32:F5:51",
                        "devices": [
                            {"address": "AA:BB:CC:DD:EE:01", "name": "小米手环 8", "paired": true, "connected": true,
                             "trusted": true, "rssi": -52},
                            {"address": "AA:BB:CC:DD:EE:02", "name": "Redmi Buds 5", "paired": false, "connected": false,
                             "trusted": false, "rssi": -71},
                            {"address": "AA:BB:CC:DD:EE:03", "name": "Mi TV S65", "paired": true, "connected": false,
                             "trusted": true, "rssi": -66},
                        ],
                    }),
                );
                apply_gps(
                    &w,
                    &json!({"enabled": true, "gpsd": true, "mode": 3,
                            "lat": 34.3432, "lon": 108.9643, "alt": 424.0,
                            "epx": 4.2, "epy": 5.1, "speed": 0.3}),
                );
                apply_process(
                    &w,
                    &json!([
                        {"pid": 812, "name": "xtokenhub", "cpu_usage": 23.4, "memory_mb": 412},
                        {"pid": 331, "name": "mihomo", "cpu_usage": 8.1, "memory_mb": 188},
                        {"pid": 1, "name": "init", "cpu_usage": 0.1, "memory_mb": 12},
                        {"pid": 902, "name": "device-monitor-server", "cpu_usage": 3.2, "memory_mb": 96},
                        {"pid": 77, "name": "slint-panel", "cpu_usage": 6.5, "memory_mb": 132},
                    ]),
                );
                apply_services(&w);
                apply_alerts(
                    &w,
                    &json!([
                        {"level": "warning", "title": "内存偏高", "message": "使用率 71% 超过阈值 70%", "timestamp": chrono::Utc::now().timestamp() - 600},
                    ]),
                );
                t += 2.0;
                std::thread::sleep(Duration::from_secs(2));
            }
        });
    }
    // Token 侧：合成 REST 数据 + 模拟 2Hz 吞吐
    {
        let w = w.clone();
        spawn_named("demo-token", move || {
            loop {
                let models = json!([
                    {"name": "glm-4.7-plus", "requests": 1284, "total_tokens": 3_842_100, "cost_usd": 4.83},
                    {"name": "claude-sonnet-4-6", "requests": 642, "total_tokens": 2_105_400, "cost_usd": 12.94},
                    {"name": "deepseek-v4", "requests": 388, "total_tokens": 988_200, "cost_usd": 0.41},
                    {"name": "qwen3.5-max", "requests": 201, "total_tokens": 512_800, "cost_usd": 0.62},
                    {"name": "gemini-3-flash", "requests": 96, "total_tokens": 180_400, "cost_usd": 0.12},
                ]);
                let chans = json!([
                    {"name": "bigmodel 官方", "requests": 1284, "avg_ms": 1820.0, "cost_usd": 4.83},
                    {"name": "cc.ovicm.us", "requests": 642, "avg_ms": 4310.0, "cost_usd": 12.94},
                    {"name": "deepseek 官方", "requests": 388, "avg_ms": 940.0, "cost_usd": 0.41},
                    {"name": "aliyun dashscope", "requests": 201, "avg_ms": 11_200.0, "cost_usd": 0.62},
                ]);
                let keys = json!([
                    {"name": "macbook-claude-code", "requests": 1102, "cost_usd": 11.2},
                    {"name": "home-assistant", "requests": 903, "cost_usd": 3.1},
                    {"name": "openclaw-bot", "requests": 406, "cost_usd": 2.4},
                    {"name": "ci-pipeline", "requests": 200, "cost_usd": 0.6},
                ]);
                let trend = Value::Array(
                    (0..7)
                        .map(|i| json!({"requests": (600.0 + 380.0 * (i as f64 * 1.1).sin().abs()) as i64}))
                        .collect(),
                );
                apply_token(
                    &w,
                    Some(&json!({"total_requests": 183, "success_requests": 181, "total_tokens": 812_400,
                                 "cached_tokens": 402_100, "cost_usd": 2.16, "cache_hit_rate": 0.495})),
                    Some(&json!({"total_requests": 2611, "error_requests": 47, "avg_duration_ms": 3180.0,
                                 "cache_hit_rate": 0.61, "prompt_tokens": 4_120_000, "completion_tokens": 1_820_000})),
                    Some(&trend),
                    Some(&models),
                    Some(&chans),
                    Some(&keys),
                    Some(&json!({"total_tokens": 38_420_000, "peak_day_tokens": 4_210_000,
                                 "peak_day": "2026-09-23", "current_streak": 41, "max_streak": 58})),
                    Some(&json!({"projected_usd": 2.84, "daily_avg_usd": 2.31})),
                    Some(&json!({"display_currency": "CNY", "usd_cny_rate": 7.19, "monthly_budget_usd": 200.0})),
                    Some(&json!({"items": [
                        {"channel_name": "bigmodel 官方", "balance": {"currency": "CNY", "total": 186.4}},
                        {"channel_name": "cc.ovicm.us", "balance": {"currency": "USD", "total": 23.7}},
                    ]})),
                    Some(&json!({"items": [
                        {"id": 1, "name": "bigmodel 官方", "provider": "", "status": 1},
                        {"id": 2, "name": "cc.ovicm.us", "provider": "", "status": 1},
                    ]})),
                    true,
                    42,
                );
                set_ws_ok(&w, true, None);
                std::thread::sleep(Duration::from_secs(15));
            }
        });
    }
    {
        let w = w.clone();
        spawn_named("demo-tps", move || {
            let mut tps: VecDeque<f32> = VecDeque::new();
            let mut t = 0f64;
            loop {
                let burst = (t % 40.0 < 12.0) as i32;
                let v = if burst == 1 { (30.0 + 25.0 * (t * 2.7).sin()).max(2.0) as f32 } else { 0.0 };
                tps.push_back(v);
                while tps.len() > TPS_POINTS {
                    tps.pop_front();
                }
                let vals: Vec<f32> = tps.iter().copied().collect();
                let (line, area) = polyline(&vals, TPS_W, TPS_H, "");
                let cur = v;
                let streams = if burst == 1 { 2 } else { 0 };
                let last = "glm-4.7-plus · bigmodel 官方 · macbook-claude-code · 1.2万 tokens · ¥2.8140 · 6.4s";
                w.ui_in_event_loop(move |ui| {
                    let tok = ui.global::<Tok>();
                    tok.set_tps(cur);
                    tok.set_tps_str(format!("{cur:.0}").into());
                    tok.set_streams(streams);
                    tok.set_tps_line(line.into());
                    tok.set_tps_area(area.into());
                    tok.set_last_req(last.into());
                })
                .ok();
                t += 0.5;
                std::thread::sleep(Duration::from_millis(500));
            }
        });
    }
    // demo 天气
    {
        let w = w.clone();
        spawn_named("demo-weather", move || {
            loop {
                w.ui_in_event_loop(|ui| {
                    let clk = ui.global::<Clk>();
                    clk.set_w_ok(true);
                    clk.set_w_temp_c(21.9);
                    clk.set_w_temp("22".into());
                    clk.set_w_desc("多云".into());
                    clk.set_w_wet(false);
                    clk.set_w_feels("体感 20°".into());
                    clk.set_w_wind("东南 3.2 m/s".into());
                    clk.set_w_range("今日 17~27°C · 降水概率 10%".into());
                    clk.set_w_extra("湿度 52% · 降水 0.0mm · 日出 06:28 · 日落 18:52".into());
                    clk.set_w_note("西安 · Open-Meteo".into());
                })
                .ok();
                std::thread::sleep(Duration::from_secs(900));
            }
        });
    }
}

fn demo_hist(t: f64, amp: f64) -> Vec<f32> {
    (0..HIST_BARS)
        .map(|i| {
            let x = t + i as f64 * 0.35;
            (50.0 + 45.0 * (x * 0.9).sin() * amp).clamp(2.0, 100.0) as f32
        })
        .collect()
}

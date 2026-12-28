//! 系统 / Token 数据轮询与向 Slint 全局属性的映射。

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use chrono::{Local, TimeZone};
use serde_json::{Value, json};
use slint::{ComponentHandle, Weak};

use crate::api::{fetch_json, jb, jf, ji, js};
use crate::config::{BASE, HIST_BARS, TPS_POINTS, TREND_H, TREND_W, XTB, XTB_WS};
use crate::format::{fmt_mb, fmt_speed, fmt_tokens, fmt_uptime, polyline, ring_arc, vpn_node_text};
use crate::runtime::{
    REFRESH_REQUESTED, SCREEN_ON, TPS_SEQ, TPS_STREAMS, TPS_WIN, UiInEventLoop, read_screen_on, spawn_named,
    sync_model, tracing_or_log,
};
use crate::{App, BtDevice, HotspotClient, Sys, Tok, Ui};

// ────────────────────────── 系统轮询线程 ──────────────────────────

/// hardware 侧最新值（apply_overview 组合电池胶囊/底部信息行时读取；
/// protocol_label 只在 hardware 接口里有，overview 的 battery 节点没有）。
struct HwLatest {
    /// 三态：`wired`（USB）/ `wireless` / `none`
    charge_source: String,
    /// 充电器侧实测电压（µV，驱动在非充电态固定返回 0）
    charger_voltage_uv: f64,
    /// 充电器侧实测电流（µA，同上）
    charger_current_ua: f64,
    /// 充电功率（W，充电器侧；驱动无读数时为 0）
    power_w: f64,
    /// 当前充电限流（已格式化，如 "1.9A"）
    limit_s: String,
    brightness: String,
    protocol: String,
}

static HW_LATEST: Mutex<HwLatest> = Mutex::new(HwLatest {
    charge_source: String::new(),
    charger_voltage_uv: 0.0,
    charger_current_ua: 0.0,
    power_w: 0.0,
    limit_s: String::new(),
    brightness: String::new(),
    protocol: String::new(),
});

pub(crate) fn spawn_system_poller(w: Weak<App>) {
    spawn_named("sys-poll", move || {
        let mut prev_net: HashMap<String, (u64, u64, i64)> = HashMap::new();
        let mut cpu_hist: Vec<f32> = Vec::new();
        let mut mem_hist: Vec<f32> = Vec::new();
        let mut fail = 0u32;
        let mut it = 0u64;
        // 静态系统信息（发行版 / 内核 / 机型）只在启动后拉一次，失败则下轮重试
        let mut sys_info_loaded = false;
        loop {
            it += 1;
            // 熄屏降负载：跳过拉取与上屏（screen-watch 负责唤醒，醒来 ≤2s 恢复）
            if !SCREEN_ON.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_secs(2));
                continue;
            }
            if !sys_info_loaded && let Ok(v) = fetch_json(&format!("{BASE}/system/info")) {
                apply_sys_info(&w, &v);
                sys_info_loaded = true;
            }
            match fetch_json(&format!("{BASE}/system/overview")) {
                Ok(ov) => {
                    fail = 0;
                    let ts = jf(&ov, "timestamp") as i64;
                    // 网速差分
                    let mut rx_sum = 0.0f64;
                    let mut tx_sum = 0.0f64;
                    let mut ip = "--".to_string();
                    if let Some(nets) = ov.get("network").and_then(|v| v.as_array()) {
                        for n in nets {
                            if !jb(n, "is_up") || js(n, "name") == "lo" {
                                continue;
                            }
                            let name = js(n, "name");
                            let rx = jf(n, "rx_bytes") as u64;
                            let tx = jf(n, "tx_bytes") as u64;
                            if ip == "--"
                                && let Some(v4) = n
                                    .get("ip_addresses")
                                    .and_then(|v| v.as_array())
                                    .and_then(|a| a.iter().find(|i| !i.as_str().unwrap_or("").contains(':')))
                                    .and_then(|i| i.as_str())
                            {
                                ip = v4.to_string();
                            }
                            if let Some(&(prx, ptx, pts)) = prev_net.get(&name) {
                                let dt = (ts - pts) as f64;
                                if dt > 0.0 {
                                    rx_sum += rx.saturating_sub(prx) as f64 / dt;
                                    tx_sum += tx.saturating_sub(ptx) as f64 / dt;
                                }
                            }
                            prev_net.insert(name, (rx, tx, ts));
                        }
                    }
                    // 历史环形（等化器）
                    let cpu = ov.pointer("/cpu/overall_usage").and_then(|v| v.as_f64()).unwrap_or(0.0);
                    let mem_pct = ov.pointer("/memory/usage_percent").and_then(|v| v.as_f64()).unwrap_or(0.0);
                    push_hist(&mut cpu_hist, cpu as f32, HIST_BARS);
                    push_hist(&mut mem_hist, mem_pct as f32, HIST_BARS);

                    apply_overview(&w, &ov, &ip, rx_sum, tx_sum, &cpu_hist, &mem_hist);
                }
                Err(e) => {
                    fail += 1;
                    tracing_or_log(&format!("overview 拉取失败({fail}): {e}"));
                    if fail >= 3 {
                        let w2 = w.clone();
                        w2.ui_in_event_loop(|ui| {
                            ui.global::<Sys>().set_online(false);
                        })
                        .ok();
                    }
                }
            }

            if it.is_multiple_of(2) {
                if let Ok(v) = fetch_json(&format!("{BASE}/hardware")) {
                    apply_hardware(&w, &v);
                }
                if let Ok(v) = fetch_json(&format!("{BASE}/process")) {
                    apply_process(&w, &v);
                }
            }
            if it.is_multiple_of(5) {
                if let Ok(v) = fetch_json(&format!("{BASE}/disk")) {
                    apply_disk(&w, &v);
                }
                if let Ok(v) = fetch_json(&format!("{BASE}/network/wifi")) {
                    apply_wifi(&w, &v);
                }
                if let Ok(v) = fetch_json(&format!("{BASE}/network/bluetooth")) {
                    apply_bluetooth(&w, &v);
                }
                if let Ok(v) = fetch_json(&format!("{BASE}/network/gps")) {
                    apply_gps(&w, &v);
                }
                if let Ok(v) = fetch_json(&format!("{BASE}/network/hotspot")) {
                    apply_hotspot(&w, &v);
                }
            }
            if it.is_multiple_of(15) {
                apply_services(&w);
                if let Ok(v) = fetch_json(&format!("{BASE}/alerts")) {
                    apply_alerts(&w, &v);
                }
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    });
}

fn push_hist(v: &mut Vec<f32>, x: f32, cap: usize) {
    v.push(x);
    while v.len() > cap {
        v.remove(0);
    }
}

fn hostname() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname").map(|s| s.trim().to_string()).unwrap_or_else(|_| {
        std::process::Command::new("hostname")
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_else(|| "device".into())
    })
}

fn battery_status_cn(status: &str) -> (String, bool) {
    match status {
        "Charging" => ("充电中".into(), true),
        "Supplement" => ("电池补压".into(), false),
        "Full" => ("已充满".into(), false),
        "Discharging" => ("放电中".into(), false),
        "Not charging" => ("未充电".into(), false),
        other => (other.to_string(), false),
    }
}

pub(crate) fn apply_overview(
    w: &Weak<App>,
    ov: &Value,
    ip: &str,
    rx: f64,
    tx: f64,
    cpu_hist: &[f32],
    mem_hist: &[f32],
) {
    let ov = ov.clone();
    let cpu_usage = ov.pointer("/cpu/overall_usage").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let cores: Vec<crate::CoreRow> = ov
        .pointer("/cpu/cores")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .map(|c| crate::CoreRow {
                    id: jf(c, "id") as i32,
                    usage: jf(c, "usage") as f32,
                    freq: format!("{}", jf(c, "frequency_mhz") as i64).into(),
                })
                .collect()
        })
        .unwrap_or_default();
    let mut thermal: Vec<(String, f64)> = ov
        .get("thermal")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().map(|t| (js(t, "name").replace("-thermal", ""), jf(t, "temp_celsius"))).collect())
        .unwrap_or_default();
    thermal.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let thermal_rows: Vec<crate::ThermalRow> = thermal
        .into_iter()
        .take(6)
        .map(|(n, t)| crate::ThermalRow { name: n.into(), temp: t as f32, temp_str: format!("{t:.1}").into() })
        .collect();

    let mem_used = ji(ov.pointer("/memory").unwrap_or(&json!({})), "used_mb");
    let mem = ov.get("memory").cloned().unwrap_or(json!({}));
    let mem_total = ji(&mem, "total_mb");
    let mem_avail = ji(&mem, "available_mb");
    let swap_u = ji(&mem, "swap_used_mb");
    let swap_t = ji(&mem, "swap_total_mb");

    let bat = ov.get("battery").cloned().unwrap_or(json!({}));
    let bat_pct =
        if ji(&bat, "display_capacity_pct") > 0 { ji(&bat, "display_capacity_pct") } else { ji(&bat, "capacity") };
    let (charge_source, hw_protocol, hw_brightness, chg_v_uv, chg_i_ua, hw_power, hw_limit) = {
        let g = HW_LATEST.lock().unwrap_or_else(|p| p.into_inner());
        (
            g.charge_source.clone(),
            g.protocol.clone(),
            g.brightness.clone(),
            g.charger_voltage_uv,
            g.charger_current_ua,
            g.power_w,
            g.limit_s.clone(),
        )
    };
    // 三态：USB / 无线 / 未充电。charger_online 只代表 USB，不能用它判断无线
    let powered = matches!(charge_source.as_str(), "wired" | "wireless");
    let wireless = charge_source == "wireless";
    let source_label = match charge_source.as_str() {
        "wired" => "USB 充电",
        "wireless" => "无线充电",
        _ => "未充电",
    };
    let (mut status_cn, mut charging) = battery_status_cn(&js(&bat, "status"));
    // qcom-battery/status 在无线充电时可能仍报 Discharging，以 idt 三态为准；
    // 「电池补压」是已确认的独立状态，不能被改写成「无线充电」。
    if wireless && matches!(status_cn.as_str(), "充电中" | "放电中" | "未充电") {
        status_cn = "无线充电".into();
        charging = true;
    }
    let protocol = if hw_protocol.is_empty() { js(&bat, "protocol_label") } else { hw_protocol };
    let pill = if powered {
        if protocol.is_empty() { source_label.to_string() } else { format!("{source_label} · {protocol}") }
    } else {
        status_cn.to_string()
    };
    let remain = match ji(&bat, "time_left_min") {
        0 => "--".to_string(),
        n if n > 0 => format!("{}h{}m", n / 60, n % 60),
        n => format!("充{}h{}m", (-n) / 60, (-n) % 60),
    };
    let health = jf(&bat, "health_percent");
    let health_s = if health > 0.0 {
        format!("健康 {:.0}%（实际 {:.1}Ah） · ", health, jf(&bat, "capacity_mah") / 1000.0)
    } else {
        String::new()
    };
    let bat_limit = format!("{}上限 {}%", health_s, ji(&bat, "effective_max_pct"));
    let mut limit2 = if hw_brightness.is_empty() || hw_brightness == "--" {
        String::new()
    } else {
        format!("背光 {}%", hw_brightness)
    };
    if jb(&bat, "is_degraded") {
        limit2.push_str(if limit2.is_empty() { "容量已下降" } else { " · 容量已下降" });
    } else if jb(&bat, "at_charge_limit") {
        limit2.push_str(if limit2.is_empty() { "已到充电上限" } else { " · 已到充电上限" });
    }
    let bat_limit2 = if powered {
        format!("限流 {}{}{}", hw_limit, if limit2.is_empty() { "" } else { " · " }, limit2)
    } else {
        limit2
    };
    // 充电电压/电流：充电器侧有读数就用（仅 status=Charging 时驱动才给），
    // 充满/未充电时 qcom_smbx 固定返回 0，回退到电池侧，标签随之变成「电池…」。
    let bat_v = jf(&bat, "voltage_v");
    let bat_i = jf(&bat, "current_ma").abs();
    let chg_v = if chg_v_uv > 0.0 { format!("{:.2}V", chg_v_uv / 1_000_000.0) } else { format!("{bat_v:.2}V") };
    let chg_i = if chg_i_ua.abs() >= 1_000_000.0 {
        format!("{:.2}A", chg_i_ua.abs() / 1_000_000.0)
    } else if chg_i_ua.abs() > 0.0 {
        format!("{:.0}mA", chg_i_ua.abs() / 1000.0)
    } else {
        format!("{bat_i:.0}mA")
    };
    // 电池功率：充满/仅供电时没有功率流入，直接给状态，不再显示 0.0W
    let power_str = if powered && !charging { status_cn.to_string() } else { format!("{:.1}W", jf(&bat, "power_w")) };
    // 充电功率：充电中优先取充电器侧输入功率，驱动无读数时（无线）回退电池侧
    let chg_p = if !powered {
        "--".to_string()
    } else if charging {
        let pw = if hw_power > 0.05 { hw_power } else { jf(&bat, "power_w") };
        format!("{pw:.1}W")
    } else {
        status_cn.to_string()
    };

    let mihomo = ov.get("mihomo").cloned().unwrap_or(json!({}));
    let uptime = jf(&ov, "uptime") as i64;
    let load = ov
        .get("load_avg")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().map(|v| format!("{:.2}", v.as_f64().unwrap_or(0.0))).collect::<Vec<_>>().join(" / "))
        .unwrap_or_else(|| "-- / -- / --".into());

    let cpu_hist_rows: Vec<f32> = pad_hist(cpu_hist, HIST_BARS);
    let mem_hist_rows: Vec<f32> = pad_hist(mem_hist, HIST_BARS);

    let w2 = w.clone();
    let ip = ip.to_string();
    w2.ui_in_event_loop(move |ui| {
        let sys = ui.global::<Sys>();
        sys.set_online(true);
        sys.set_hostname(hostname().into());
        sys.set_ip(ip.into());
        sys.set_uptime(fmt_uptime(uptime).into());
        sys.set_load(load.into());
        sys.set_procs_count(format!("{}", ji(&ov, "process_count")).into());
        sys.set_cpu_usage(cpu_usage as f32);
        sys.set_cpu_str(format!("{cpu_usage:.1}").into());
        sys.set_cores(sync_model(sys.get_cores(), cores));
        sys.set_cpu_history(sync_model(sys.get_cpu_history(), cpu_hist_rows));
        sys.set_governor({
            // governor 不在 overview 里，由 hardware 轮询补充；此处保留旧值
            let g = sys.get_governor().to_string();
            if g.is_empty() { "--".into() } else { g.into() }
        });

        let thermal_model = thermal_rows;
        sys.set_thermal(sync_model(sys.get_thermal(), thermal_model));

        let mem_pct = jf(&mem, "usage_percent");
        sys.set_mem_pct(mem_pct as f32);
        sys.set_mem_str(format!("{mem_pct:.1}").into());
        sys.set_mem_used(fmt_mb(mem_used).into());
        sys.set_mem_total(fmt_mb(mem_total).into());
        sys.set_mem_avail(fmt_mb(mem_avail).into());
        sys.set_mem_swap(format!("{swap_u}/{swap_t} MB").into());
        sys.set_mem_history(sync_model(sys.get_mem_history(), mem_hist_rows));

        sys.set_bat_pct(bat_pct as f32);
        sys.set_bat_str(format!("{bat_pct}").into());
        sys.set_bat_pill(pill.into());
        sys.set_bat_charging(charging);
        sys.set_bat_protocol(protocol.into());
        sys.set_bat_voltage(format!("{:.2}", jf(&bat, "voltage_v")).into());
        sys.set_bat_current(format!("{:.0}", jf(&bat, "current_ma").abs()).into());
        sys.set_bat_power_str(power_str.into());
        sys.set_bat_chg_p(chg_p.into());
        sys.set_bat_chg_v(chg_v.into());
        sys.set_bat_chg_i(chg_i.into());
        let bt = jf(&bat, "temp_celsius");
        sys.set_bat_temp(bt as f32);
        sys.set_bat_temp_str(format!("{bt:.1} °C").into());
        sys.set_bat_remain(remain.into());
        sys.set_bat_limit(bat_limit.into());
        sys.set_bat_limit2(bat_limit2.into());
        sys.set_bat_ring(ring_arc(bat_pct as f64).into());

        sys.set_rx(fmt_speed(rx).into());
        sys.set_tx(fmt_speed(tx).into());
        let vpn_ok = jb(&mihomo, "available");
        sys.set_vpn_ok(vpn_ok);
        sys.set_vpn_kind(if jb(&mihomo, "tun_enabled") { "TUN" } else { "代理" }.into());
        sys.set_vpn_node(vpn_node_text(&mihomo).into());
        sys.set_vpn_conn(format!("连接 {}", ji(&mihomo, "connection_count")).into());
        sys.set_vpn_mode(format!("{} 模式", js(&mihomo, "mode")).into());
    })
    .ok();
}

fn pad_hist(v: &[f32], cap: usize) -> Vec<f32> {
    let mut out = vec![0.0f32; cap];
    let n = v.len().min(cap);
    out[cap - n..].copy_from_slice(&v[v.len() - n..]);
    out
}

pub(crate) fn apply_hardware(w: &Weak<App>, v: &Value) {
    let gpu = v.get("gpu").cloned().unwrap_or(json!({}));
    let charging = v.get("charging").cloned().unwrap_or(json!({}));
    let brightness = v.get("brightness").cloned().unwrap_or(json!({}));
    let suspended = jb(&gpu, "suspended");
    let cur = jf(&gpu, "cur_freq_mhz") as i64;
    let min = jf(&gpu, "min_freq_mhz") as i64;
    let max = jf(&gpu, "max_freq_mhz") as i64;
    let gov = js(&gpu, "governor");
    let gpu_pct = if max > 0 { cur as f64 / max as f64 * 100.0 } else { 0.0 };
    let freq_s = if suspended { "休眠".to_string() } else { format!("{cur}") };
    let range = format!("调速区间 {min}–{max}MHz · {}", if gov.is_empty() { "n/a" } else { &gov });
    // 三态来源；旧版服务端没有 charge_source 字段时按 USB online 兜底
    let charge_source = match js(&charging, "charge_source") {
        s if s.is_empty() => {
            if jb(&charging, "charger_online") {
                "wired".to_string()
            } else {
                "none".to_string()
            }
        }
        s => s,
    };
    let protocol = js(&charging, "protocol_label");
    let current_max = jf(&charging, "current_max_ua") as i64;
    let limit_s = if current_max >= 1_000_000 {
        format!("{:.1}A", current_max as f64 / 1_000_000.0)
    } else if current_max > 0 {
        format!("{}mA", current_max / 1000)
    } else {
        "--".to_string()
    };
    let br = jf(&brightness, "percent") as i64;
    // 熄屏检测（msm 把 bl_power=4 当 DPMS）
    let screen_on = read_screen_on();
    {
        let mut g = HW_LATEST.lock().unwrap_or_else(|p| p.into_inner());
        *g = HwLatest {
            charge_source,
            charger_voltage_uv: jf(&charging, "charger_voltage_uv"),
            charger_current_ua: jf(&charging, "charger_current_ua"),
            power_w: jf(&charging, "power_w"),
            limit_s,
            brightness: format!("{br}"),
            protocol: protocol.clone(),
        };
    }

    w.ui_in_event_loop(move |ui| {
        let sys = ui.global::<Sys>();
        sys.set_gpu_suspended(suspended);
        sys.set_gpu_freq(freq_s.into());
        sys.set_gpu_range(range.into());
        sys.set_gpu_pct(gpu_pct as f32);
        sys.set_governor(if gov.is_empty() { "n/a".into() } else { gov.into() });
        ui.global::<Ui>().set_screen_on(screen_on);
        // 亮度回填：拖动期间跳过——轮询拿到的是请求落地前的旧值，回填会把旋钮拽回去
        let ui_g = ui.global::<Ui>();
        if !ui_g.get_bright_drag() {
            ui_g.set_brightness(br as f32);
            ui_g.set_brightness_text(format!("{br}%").into());
        }
    })
    .ok();
}

pub(crate) fn apply_process(w: &Weak<App>, v: &Value) {
    let mut rows: Vec<(i64, String, f64, i64)> = v
        .as_array()
        .map(|a| a.iter().map(|p| (ji(p, "pid"), js(p, "name"), jf(p, "cpu_usage"), ji(p, "memory_mb"))).collect())
        .unwrap_or_default();
    rows.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
    let count = rows.len();
    let procs: Vec<crate::ProcRow> = rows
        .into_iter()
        .take(5)
        .map(|(pid, name, cpu, mem)| crate::ProcRow {
            pid_str: format!("{pid}").into(),
            name: name.into(),
            cpu: cpu as f32,
            cpu_str: format!("{cpu:.1}").into(),
            mem: fmt_mb(mem).into(),
        })
        .collect();
    w.ui_in_event_loop(move |ui| {
        let sys = ui.global::<Sys>();
        sys.set_procs(sync_model(sys.get_procs(), procs));
        sys.set_procs_count(format!("{count}").into());
    })
    .ok();
}

pub(crate) fn apply_disk(w: &Weak<App>, v: &Value) {
    let root = v
        .as_array()
        .and_then(|a| a.iter().find(|d| js(d, "mount") == "/").or_else(|| a.first()))
        .cloned()
        .unwrap_or(json!({}));
    let pct = jf(&root, "usage_percent");
    let used = ji(&root, "used_mb");
    let total = ji(&root, "total_mb");
    let fs = js(&root, "fstype");
    let inode = jf(&root, "inode_percent");
    w.ui_in_event_loop(move |ui| {
        let sys = ui.global::<Sys>();
        sys.set_disk_pct(pct as f32);
        sys.set_disk_str(format!("{pct:.0}").into());
        sys.set_disk_used(fmt_mb(used).into());
        sys.set_disk_total(fmt_mb(total).into());
        sys.set_disk_fs(fs.into());
        sys.set_disk_inode(format!("{inode:.0}%").into());
    })
    .ok();
}

pub(crate) fn apply_wifi(w: &Weak<App>, v: &Value) {
    let connected = jb(v, "connected");
    let ssid = js(v, "ssid");
    let signal = jf(v, "signal_dbm") as i64;
    let band = js(v, "band");
    let ch = jf(v, "channel") as i64;
    let bitrate = js(v, "bitrate");
    let detail = if connected { format!("{band} · 信道{ch} · {bitrate}") } else { String::new() };
    w.ui_in_event_loop(move |ui| {
        let sys = ui.global::<Sys>();
        sys.set_wifi_ok(connected);
        sys.set_wifi_ssid(if connected { ssid.into() } else { "WiFi 未连接".into() });
        sys.set_wifi_signal(signal as i32);
        sys.set_wifi_signal_str(if connected { format!("{signal} dBm").into() } else { "--".into() });
        sys.set_wifi_detail(detail.into());
    })
    .ok();
}

pub(crate) fn apply_bluetooth(w: &Weak<App>, v: &Value) {
    let v = v.clone();
    w.ui_in_event_loop(move |ui| {
        apply_bluetooth_value(ui, &v);
    })
    .ok();
}

/// 把 /api/network/bluetooth 的整包数据写入 Slint（摘要 + 适配器信息 + 设备列表）。
/// 必须在 UI 事件循环里调用。
pub(crate) fn apply_bluetooth_value(ui: &App, v: &Value) {
    let powered = jb(v, "powered");
    let address = js(v, "address");
    let name = js(v, "name");
    let rows: Vec<BtDevice> = v
        .get("devices")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|d| {
                    let rssi = jf(d, "rssi") as i32;
                    BtDevice {
                        address: js(d, "address").into(),
                        name: js(d, "name").into(),
                        paired: jb(d, "paired"),
                        connected: jb(d, "connected"),
                        trusted: jb(d, "trusted"),
                        rssi,
                        rssi_str: if rssi == 0 { String::new() } else { format!("{rssi} dBm") }.into(),
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    let connected = rows.iter().filter(|d| d.connected).count();
    let text = if powered {
        if connected > 0 { format!("蓝牙 开 · {connected} 台连接") } else { "蓝牙 开".to_string() }
    } else {
        "蓝牙 关".to_string()
    };
    let sys = ui.global::<Sys>();
    sys.set_bt(text.into());
    sys.set_bt_on(powered);
    sys.set_bt_address(address.into());
    sys.set_bt_name(name.into());
    sys.set_bt_devices(sync_model(sys.get_bt_devices(), rows));
}

/// 系统版本 / 内核版本 / 机型：设置页「系统」卡，静态信息只在启动后拉一次。
pub(crate) fn apply_sys_info(w: &Weak<App>, v: &Value) {
    let os = js(v, "os_pretty");
    let os_name = js(v, "os_name");
    let kernel = js(v, "kernel");
    let arch = js(v, "arch");
    let model = js(v, "model");
    w.ui_in_event_loop(move |ui| {
        let sys = ui.global::<Sys>();
        if !os.is_empty() {
            sys.set_os_version(os.into());
        }
        if !os_name.is_empty() {
            sys.set_os_name(os_name.into());
        }
        if !kernel.is_empty() {
            sys.set_kernel_version(kernel.into());
        }
        if !arch.is_empty() {
            sys.set_os_arch(arch.into());
        }
        if !model.is_empty() {
            sys.set_device_model(model.into());
        }
    })
    .ok();
}

/// GPS 状态回填：开关来自 `perseus-gps.service`，定位文案来自 gpsd TPV mode。
/// 关闭时清空 gps-fix，按钮显示「已关闭」而不是残留的「3D 定位」。
pub(crate) fn apply_gps(w: &Weak<App>, v: &Value) {
    let on = jb(v, "enabled");
    let gpsd = jb(v, "gpsd");
    let mode = ji(v, "mode");
    let fix = match mode {
        2 => "2D 定位",
        3 => "3D 定位",
        1 => "搜星中",
        _ => "",
    };
    let fixed = on && gpsd && mode >= 2;
    let service = if !on {
        "已停止".to_string()
    } else if gpsd {
        "gpsd 运行中".to_string()
    } else {
        "gpsd 未运行".to_string()
    };
    let (lat, lon, alt, acc, speed) = if fixed {
        (
            format!("{:.6}°", jf(v, "lat")),
            format!("{:.6}°", jf(v, "lon")),
            format!("{:.1} m", jf(v, "alt")),
            format!("±{:.1} / ±{:.1} m", jf(v, "epx"), jf(v, "epy")),
            format!("{:.2} m/s", jf(v, "speed")),
        )
    } else {
        (
            "--".to_string(),
            "--".to_string(),
            "--".to_string(),
            "--".to_string(),
            "--".to_string(),
        )
    };
    let updated = format!("更新 {}", chrono::Local::now().format("%H:%M:%S"));
    w.ui_in_event_loop(move |ui| {
        let sys = ui.global::<Sys>();
        sys.set_gps_on(on);
        sys.set_gps_fix(if on { fix } else { "" }.into());
        sys.set_gps_service(service.into());
        sys.set_gps_lat(lat.into());
        sys.set_gps_lon(lon.into());
        sys.set_gps_alt(alt.into());
        sys.set_gps_acc(acc.into());
        sys.set_gps_speed(speed.into());
        sys.set_gps_updated(updated.into());
    })
    .ok();
}

/// 热点状态回填：开关来自 `/api/network/hotspot` 的 `active`（服务 active 且 ap0 存在）。
pub(crate) fn apply_hotspot(w: &Weak<App>, v: &Value) {
    let on = jb(v, "active");
    let state = match js(v, "state").as_str() {
        "active" => "运行中",
        "inactive" => "已停止",
        "activating" | "reloading" | "refreshing" => "启动中",
        "deactivating" => "停止中",
        "failed" => "失败",
        other if !other.is_empty() => other,
        _ => "--",
    }
    .to_string();
    let ssid = js(v, "ssid");
    let password = js(v, "password");
    let channel = js(v, "channel");
    let ip = js(v, "ip");
    let hint = js(v, "hint");
    let clients: Vec<HotspotClient> = v
        .get("clients")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|c| HotspotClient {
                    ip: js(c, "ip").into(),
                    mac: js(c, "mac").into(),
                    hostname: js(c, "hostname").into(),
                })
                .collect()
        })
        .unwrap_or_default();
    let updated = format!("更新 {}", chrono::Local::now().format("%H:%M:%S"));
    w.ui_in_event_loop(move |ui| {
        let sys = ui.global::<Sys>();
        sys.set_hotspot_on(on);
        if on {
            // 已恢复广播时清掉上次切换失败留下的错误文案
            sys.set_hotspot_error("".into());
        }
        sys.set_hotspot_state(state.into());
        sys.set_hotspot_ssid(if ssid.is_empty() { "--".to_string() } else { ssid }.into());
        sys.set_hotspot_password(if password.is_empty() { "--".to_string() } else { password }.into());
        sys.set_hotspot_channel(if channel.is_empty() { "--".to_string() } else { channel }.into());
        sys.set_hotspot_ip(if ip.is_empty() { "--".to_string() } else { ip }.into());
        sys.set_hotspot_hint(hint.into());
        sys.set_hotspot_clients(sync_model(sys.get_hotspot_clients(), clients));
        sys.set_hotspot_updated(updated.into());
    })
    .ok();
}

pub(crate) fn apply_services(w: &Weak<App>) {
    let mut rows = Vec::new();
    for s in ["mihomo", "syncthing", "device-monitor", "xtokenhub"] {
        let state = std::process::Command::new("systemctl")
            .args(["is-active", s])
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_else(|| "unknown".into());
        let label = match state.as_str() {
            "active" => "运行",
            "inactive" => "停止",
            "failed" => "失败",
            _ => "未知",
        };
        rows.push(crate::SvcRow { name: s.into(), state: label.into() });
    }
    w.ui_in_event_loop(move |ui| {
        let sys = ui.global::<Sys>();
        sys.set_services(sync_model(sys.get_services(), rows));
    })
    .ok();
}

pub(crate) fn apply_alerts(w: &Weak<App>, v: &Value) {
    let first = v.as_array().and_then(|a| a.first()).cloned().unwrap_or(Value::Null);
    let (title, msg, time, level) = if first.is_null() {
        (String::new(), String::new(), String::new(), "info".to_string())
    } else {
        let ts = ji(&first, "timestamp");
        let time = chrono::DateTime::from_timestamp(ts, 0)
            .map(|d| {
                use chrono::TimeZone;
                Local.from_utc_datetime(&d.naive_utc()).format("%H:%M").to_string()
            })
            .unwrap_or_default();
        (js(&first, "title"), js(&first, "message"), time, js(&first, "level"))
    };
    w.ui_in_event_loop(move |ui| {
        let sys = ui.global::<Sys>();
        sys.set_alert_title(title.into());
        sys.set_alert_msg(msg.into());
        sys.set_alert_time(time.into());
        sys.set_alert_level(level.into());
    })
    .ok();
}

// ────────────────────────── Token 页轮询 ──────────────────────────

pub(crate) fn spawn_token_poller(w: Weak<App>) {
    spawn_named("xtb-poll", move || {
        loop {
            // 熄屏降负载：跳过 stats 拉取与上屏（醒来 ≤5s 恢复，WS 样本照常进滑窗）
            if !SCREEN_ON.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_secs(5));
                continue;
            }
            let midnight = Local::now()
                .date_naive()
                .and_hms_opt(0, 0, 0)
                .and_then(|d| Local.from_local_datetime(&d).single())
                .map(|d| d.timestamp())
                .unwrap_or(0);
            let t0 = Instant::now();
            let today = fetch_json(&format!("{XTB}/stats/summary?since={midnight}")).ok();
            let d7 = fetch_json(&format!("{XTB}/stats/summary?hours=168")).ok();
            let trend = fetch_json(&format!("{XTB}/stats/trend?hours=168&bucket=day")).ok();
            let by_model = fetch_json(&format!("{XTB}/stats/by-model?hours=168")).ok();
            let by_channel = fetch_json(&format!("{XTB}/stats/by-channel?hours=168")).ok();
            let by_key = fetch_json(&format!("{XTB}/stats/by-key?hours=168")).ok();
            let lifetime = fetch_json(&format!("{XTB}/stats/lifetime")).ok();
            let forecast = fetch_json(&format!("{XTB}/stats/cost/forecast")).ok();
            let billing = fetch_json(&format!("{XTB}/settings/billing")).ok();
            let balances = fetch_json(&format!("{XTB}/channels/balances")).ok();
            let channels = fetch_json(&format!("{XTB}/channels")).ok();
            let rest_ok = today.is_some();
            let http_ms = t0.elapsed().as_millis();

            apply_token(
                &w,
                today.as_ref(),
                d7.as_ref(),
                trend.as_ref(),
                by_model.as_ref(),
                by_channel.as_ref(),
                by_key.as_ref(),
                lifetime.as_ref(),
                forecast.as_ref(),
                billing.as_ref(),
                balances.as_ref(),
                channels.as_ref(),
                rest_ok,
                http_ms,
            );

            // 15s 轮询；stats.updated 事件把间隔压到 5s
            let mut waited = 0u64;
            while waited < 15 {
                std::thread::sleep(Duration::from_millis(500));
                waited += 1; // 最快 5s 一刷：sleep 10 拍后允许
                if waited >= 10 && REFRESH_REQUESTED.swap(false, Ordering::Relaxed) {
                    break;
                }
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_token(
    w: &Weak<App>,
    today: Option<&Value>,
    d7: Option<&Value>,
    trend: Option<&Value>,
    by_model: Option<&Value>,
    by_channel: Option<&Value>,
    by_key: Option<&Value>,
    lifetime: Option<&Value>,
    forecast: Option<&Value>,
    billing: Option<&Value>,
    balances: Option<&Value>,
    _channels: Option<&Value>,
    rest_ok: bool,
    http_ms: u128,
) {
    let empty = json!({});
    let today = today.unwrap_or(&empty);
    let d7 = d7.unwrap_or(&empty);
    let rate = billing.map(|b| jf(b, "usd_cny_rate")).filter(|r| *r > 0.0).unwrap_or(7.2);
    let currency = billing.map(|b| js(b, "display_currency")).filter(|c| !c.is_empty()).unwrap_or_else(|| "CNY".into());
    let is_cny = currency.eq_ignore_ascii_case("CNY");
    let money = |usd: f64| {
        if is_cny { format!("¥{:.2}", usd * rate) } else { format!("${usd:.2}") }
    };

    let total_req = ji(today, "total_requests");
    let success_rate =
        if total_req > 0 { ji(today, "success_requests") as f64 / total_req as f64 * 100.0 } else { 100.0 };

    let trend_pts: Vec<f32> = trend
        .and_then(|t| t.as_array())
        .map(|a| a.iter().map(|p| ji(p, "requests") as f32).collect())
        .unwrap_or_default();
    let (trend_line, trend_area) = polyline(&trend_pts, TREND_W, TREND_H, "");

    let total_all: i64 =
        by_model.and_then(|m| m.as_array()).map(|a| a.iter().map(|r| ji(r, "requests")).sum()).unwrap_or(0);
    let models: Vec<crate::RankRow> = by_model
        .and_then(|m| m.as_array())
        .map(|a| {
            a.iter()
                .take(5)
                .map(|r| {
                    let share = if total_all > 0 { ji(r, "requests") as f64 / total_all as f64 * 100.0 } else { 0.0 };
                    crate::RankRow {
                        name: js(r, "name").into(),
                        reqs: format!("{}", ji(r, "requests")).into(),
                        tokens: fmt_tokens(ji(r, "total_tokens")).into(),
                        cost: money(jf(r, "cost_usd")).into(),
                        share: share as f32,
                        share_str: format!("{share:.0}%").into(),
                    }
                })
                .collect()
        })
        .unwrap_or_default();

    let max_reqs = by_channel
        .and_then(|m| m.as_array())
        .map(|a| a.iter().map(|r| ji(r, "requests")).max().unwrap_or(1).max(1))
        .unwrap_or(1);
    let chans: Vec<crate::ChanRow> = by_channel
        .and_then(|m| m.as_array())
        .map(|a| {
            a.iter()
                .take(4)
                .map(|r| {
                    let name = js(r, "name");
                    let bal = balances.and_then(|b| b.get("items").and_then(|i| i.as_array())).and_then(|items| {
                        items.iter().find(|x| js(x, "channel_name") == name).and_then(|x| x.get("balance")).cloned()
                    });
                    let bal_s = match bal {
                        Some(b) if jf(&b, "total") > 0.0 => {
                            let cur = js(&b, "currency");
                            format!("余额 {}{:.2}", if cur == "CNY" { "¥" } else { "$" }, jf(&b, "total"))
                        }
                        _ => "余额 —".to_string(),
                    };
                    let avg_s = jf(r, "avg_ms") / 1000.0;
                    crate::ChanRow {
                        name: name.into(),
                        reqs: format!("{}", ji(r, "requests")).into(),
                        avg: format!("{avg_s:.1}s").into(),
                        cost: money(jf(r, "cost_usd")).into(),
                        balance: bal_s.into(),
                        share: (ji(r, "requests") as f64 / max_reqs as f64 * 100.0) as f32,
                        health: avg_s as f32,
                    }
                })
                .collect()
        })
        .unwrap_or_default();

    let key_total: i64 =
        by_key.and_then(|m| m.as_array()).map(|a| a.iter().map(|r| ji(r, "requests")).sum()).unwrap_or(0);
    let keys: Vec<crate::KeyRow> = by_key
        .and_then(|m| m.as_array())
        .map(|a| {
            a.iter()
                .take(4)
                .map(|r| {
                    let share = if key_total > 0 { ji(r, "requests") as f64 / key_total as f64 * 100.0 } else { 0.0 };
                    crate::KeyRow {
                        name: js(r, "name").into(),
                        reqs: format!("{} 次", ji(r, "requests")).into(),
                        share: format!("{share:.0}%").into(),
                        cost: money(jf(r, "cost_usd")).into(),
                    }
                })
                .collect()
        })
        .unwrap_or_default();

    let lt = lifetime.unwrap_or(&empty);
    let fc = forecast.unwrap_or(&empty);
    let proj = match fc.get("projected_usd").and_then(|v| v.as_f64()) {
        Some(v) => format!("预测今日 {}", money(v)),
        None => "预测今日 样本不足".to_string(),
    };
    let err_total = ji(d7, "total_requests");
    let err_cnt = ji(d7, "error_requests");
    let err_pct = if err_total > 0 { err_cnt as f64 / err_total as f64 * 100.0 } else { 0.0 };
    let avg_ms = jf(d7, "avg_duration_ms");
    let hit7 = jf(d7, "cache_hit_rate") * 100.0;
    let budget = if jf(billing.unwrap_or(&empty), "monthly_budget_usd") > 0.0 {
        format!("月预算 {}", money(jf(billing.unwrap_or(&empty), "monthly_budget_usd")))
    } else {
        "未设月预算".to_string()
    };

    let t_tokens_s = fmt_tokens(ji(today, "total_tokens"));
    let t_cached_s = fmt_tokens(ji(today, "cached_tokens"));
    let t_cost_s = money(jf(today, "cost_usd"));
    let t_hit_s = format!("{:.1}%", jf(today, "cache_hit_rate") * 100.0);
    let success_s = format!("{success_rate:.1}");
    let daily_avg_s = format!("日均 {}", money(jf(fc, "daily_avg_usd")));
    let avg_lat_s = format!("{:.1}s", avg_ms / 1000.0);
    let cache7_s = format!("{hit7:.0}%");
    let trend_info = format!(
        "{} 次请求 / {} 次错误 · 输入 {} · 输出 {}",
        err_total,
        err_cnt,
        fmt_tokens(ji(d7, "prompt_tokens")),
        fmt_tokens(ji(d7, "completion_tokens")),
    );
    let lt_tokens_s = fmt_tokens(ji(lt, "total_tokens"));
    let peak_day = js(lt, "peak_day");
    let lt_peak_s = format!(
        "{} ({})",
        fmt_tokens(ji(lt, "peak_day_tokens")),
        if peak_day.len() >= 10 { &peak_day[5..10] } else { &peak_day }
    );
    let lt_streak_s = format!("{} / {} 天", ji(lt, "current_streak"), ji(lt, "max_streak"));
    let rest_info = format!("{http_ms}ms");

    w.ui_in_event_loop(move |ui| {
        let tok = ui.global::<Tok>();
        tok.set_rest_ok(rest_ok);
        tok.set_today_reqs(format!("{total_req}").into());
        tok.set_success_rate(success_rate as f32);
        tok.set_success_str(success_s.into());
        tok.set_t_tokens(t_tokens_s.into());
        tok.set_t_cached(t_cached_s.into());
        tok.set_t_cost(t_cost_s.into());
        tok.set_t_hit(t_hit_s.into());
        tok.set_forecast(proj.into());
        tok.set_daily_avg(daily_avg_s.into());
        tok.set_models(sync_model(tok.get_models(), models));
        tok.set_chans(sync_model(tok.get_chans(), chans));
        tok.set_keys(sync_model(tok.get_keys(), keys));
        tok.set_err_pct(err_pct as f32);
        tok.set_err_str(format!("{err_pct:.1}").into());
        tok.set_avg_lat(avg_lat_s.into());
        tok.set_avg_lat_num((avg_ms / 1000.0) as f32);
        tok.set_cache7(cache7_s.into());
        tok.set_cache7_num(hit7 as f32);
        tok.set_trend_line(trend_line.into());
        tok.set_trend_area(trend_area.into());
        tok.set_trend_info(trend_info.into());
        tok.set_lt_tokens(lt_tokens_s.into());
        tok.set_lt_peak(lt_peak_s.into());
        tok.set_lt_streak(lt_streak_s.into());
        tok.set_budget(budget.into());
        tok.set_rest_info(rest_info.into());
        if !rest_ok {
            tok.set_gw_state("REST 异常".into());
        }
    })
    .ok();
}

/// WS 长连接：2Hz 吞吐滑窗（UI 由 1s tick 限频落刷）+ 最近一次调用 + stats.updated 刷新信号。
pub(crate) fn spawn_token_ws(w: Weak<App>) {
    spawn_named("xtb-ws", move || {
        loop {
            match tungstenite::connect(XTB_WS) {
                Err(e) => {
                    set_ws_ok(&w, false, Some(format!("连接失败: {e}")));
                    std::thread::sleep(Duration::from_secs(3));
                }
                Ok((mut socket, _)) => {
                    if let tungstenite::stream::MaybeTlsStream::Plain(s) = socket.get_ref() {
                        let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
                    }
                    set_ws_ok(&w, true, None);
                    loop {
                        match socket.read() {
                            Ok(tungstenite::Message::Text(t)) => {
                                handle_ws_msg(&w, &t);
                            }
                            Ok(tungstenite::Message::Binary(b)) => {
                                if let Ok(s) = std::str::from_utf8(&b) {
                                    handle_ws_msg(&w, s);
                                }
                            }
                            Ok(tungstenite::Message::Close(_)) => {
                                set_ws_ok(&w, false, Some("被服务端关闭".into()));
                                break;
                            }
                            Ok(_) => {}
                            Err(tungstenite::Error::Io(e))
                                if e.kind() == std::io::ErrorKind::WouldBlock
                                    || e.kind() == std::io::ErrorKind::TimedOut =>
                            {
                                // 读超时：顺带消费刷新请求
                                if REFRESH_REQUESTED.swap(false, Ordering::Relaxed) {
                                    // 留给 REST 线程处理（它有自己的节流）
                                }
                            }
                            Err(e) => {
                                set_ws_ok(&w, false, Some(format!("读取失败: {e}")));
                                break;
                            }
                        }
                    }
                    std::thread::sleep(Duration::from_secs(3));
                }
            }
        }
    });
}

pub(crate) fn set_ws_ok(w: &Weak<App>, ok: bool, err: Option<String>) {
    w.ui_in_event_loop(move |ui| {
        let tok = ui.global::<Tok>();
        tok.set_ws_ok(ok);
        if ok {
            tok.set_gw_state("正常".into());
        } else if tok.get_rest_ok() {
            tok.set_gw_state("WS 断开".into());
        }
        if let Some(e) = err {
            tok.set_last_error(e.into());
        } else {
            tok.set_last_error("".into());
        }
    })
    .ok();
}

fn handle_ws_msg(w: &Weak<App>, text: &str) {
    let Ok(v) = serde_json::from_str::<Value>(text) else { return };
    match v.get("type").and_then(|t| t.as_str()).unwrap_or("") {
        "stats.throughput" => {
            let p = v.get("payload").cloned().unwrap_or(json!({}));
            let val = jf(&p, "tokens_per_sec") as f32;
            let streams = ji(&p, "active_streams") as i32;
            {
                let mut wnd = TPS_WIN.lock().unwrap_or_else(|p| p.into_inner());
                wnd.push_back(val);
                while wnd.len() > TPS_POINTS {
                    wnd.pop_front();
                }
            }
            TPS_STREAMS.store(streams, Ordering::Relaxed);
            TPS_SEQ.fetch_add(1, Ordering::Relaxed);
            // 不在这里刷 UI：交给 tick_clock 每秒统一落（否则 2Hz 消息持续喂渲染循环）
        }
        "request.completed" => {
            let p = v.get("payload").cloned().unwrap_or(json!({}));
            let cost = jf(&p, "cost_usd");
            // 币种/汇率不在 WS 事件里，用默认汇率展示（REST 轮询会带准确币种）
            let money = format!("¥{:.4}", cost * 7.2);
            let last = format!(
                "{} · {} · {} · {} tokens · {} · {}s",
                js(&p, "model"),
                js(&p, "channel_name"),
                js(&p, "key_name"),
                fmt_tokens(ji(&p, "total_tokens")),
                money,
                jf(&p, "duration_ms") / 1000.0,
            );
            w.ui_in_event_loop(move |ui| {
                ui.global::<Tok>().set_last_req(last.into());
            })
            .ok();
        }
        "stats.updated" => {
            REFRESH_REQUESTED.store(true, Ordering::Relaxed);
        }
        _ => {}
    }
}

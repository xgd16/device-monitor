//! 代理节点弹窗（点物理屏 VPN 行打开）的桥接层。
//!
//! 线程模型与 WiFi 操作页一致：UI 回调只翻转状态并起工作线程，
//! HTTP 结果经 `upgrade_in_event_loop` 回到 UI；切换成功后立即收起弹窗，
//! 底层 VPN 行先乐观更新，下一次 overview 轮询会以控制器为准校正。
//!
//! 接口：
//!   GET  /api/mihomo/options → `{ mode, group, selection, options[] }`
//!   POST /api/mihomo/mode    → `{ mode: "rule|global|direct" }`
//!   POST /api/mihomo/delay   → 触发全组测速，返回带最新延迟的 options
//!   POST /api/mihomo/select  → `{ group, name }`

use std::time::Duration;

use serde_json::{Value, json};
use slint::{ComponentHandle, Model, SharedString, Weak};

use crate::api::{fetch_json_timeout, post_json, post_unit};
use crate::config::BASE;
use crate::format::clean_proxy;
use crate::runtime::{UiInEventLoop, spawn_named, sync_model, tracing_or_log};
use crate::{App, Sys, Vpn, VpnNode};

const OPTIONS_TIMEOUT: Duration = Duration::from_secs(6);
const ACTION_TIMEOUT: Duration = Duration::from_secs(10);
/// 组测速端点：3s/节点并发，服务端 20s 预算，面板留 25s
const DELAY_TIMEOUT: Duration = Duration::from_secs(25);

/// 注册代理弹窗所有 UI 回调。
pub fn init(app: &App, weak: Weak<App>, demo: bool) {
    {
        let w = weak.clone();
        app.global::<Vpn>().on_open_vpn(move || open(&w, demo));
    }
    {
        let w = weak.clone();
        app.global::<Vpn>().on_close_vpn(move || close(&w));
    }
    {
        let w = weak.clone();
        app.global::<Vpn>().on_reload(move || load(&w, demo));
    }
    {
        let w = weak.clone();
        app.global::<Vpn>().on_test_delay(move || test_delay(&w, demo));
    }
    {
        let w = weak.clone();
        app.global::<Vpn>().on_set_mode(move |mode: SharedString| set_mode(&w, mode.to_string(), demo));
    }
    {
        let w = weak.clone();
        app.global::<Vpn>().on_pick_node(move |name: SharedString, kind: SharedString, leaf: SharedString| {
            pick(&w, name.to_string(), kind.to_string(), leaf.to_string(), demo);
        });
    }
    {
        let w = weak.clone();
        app.global::<Vpn>().on_update_subscription(move || update_subscription(&w, demo));
    }
}

fn open(w: &Weak<App>, demo: bool) {
    let Some(ui) = w.upgrade() else { return };
    let g = ui.global::<Vpn>();
    g.set_visible(true);
    g.set_busy(false);
    g.set_testing(false);
    g.set_updating(false);
    g.set_update_msg("".into());
    g.set_error("".into());
    load(w, demo);
}

fn close(w: &Weak<App>) {
    let Some(ui) = w.upgrade() else { return };
    let g = ui.global::<Vpn>();
    if g.get_busy() {
        return;
    }
    g.set_visible(false);
    g.set_error("".into());
}

/// 拉取弹窗数据。demo 模式下用合成列表，macOS 预览不需要真控制器。
fn load(w: &Weak<App>, demo: bool) {
    let Some(ui) = w.upgrade() else { return };
    let g = ui.global::<Vpn>();
    g.set_loading(true);
    g.set_error("".into());
    let mode = g.get_mode().to_string();

    let w2 = w.clone();
    spawn_named("vpn-load", move || {
        let result = if demo {
            Ok(demo_payload(&mode))
        } else {
            fetch_json_timeout(&format!("{BASE}/mihomo/options"), OPTIONS_TIMEOUT)
        };
        let _ = w2.ui_in_event_loop(move |ui| {
            let g = ui.global::<Vpn>();
            g.set_loading(false);
            match result {
                Ok(v) => apply_options(ui, &v),
                Err(e) => {
                    tracing_or_log(&format!("[vpn] 读取节点失败: {e}"));
                    g.set_error(format!("读取节点失败：{e}").into());
                }
            }
        });
    });
}

/// 把 /api/mihomo/options 的 JSON 灌进 Slint 模型。
fn apply_options(ui: &App, v: &Value) {
    let g = ui.global::<Vpn>();
    let mode = field_str(v, "mode");
    let group = field_str(v, "group");
    let selection = field_str(v, "selection");
    let options = v.get("options").and_then(Value::as_array).cloned().unwrap_or_default();

    let mut rows = Vec::with_capacity(options.len());
    for item in options {
        let name = field_str(&item, "name");
        let kind = field_str(&item, "type");
        let is_group = item.get("group").and_then(Value::as_bool).unwrap_or(false);
        let current = item.get("current").and_then(Value::as_bool).unwrap_or(false);
        let delay = item.get("delay").and_then(Value::as_i64).unwrap_or(-1) as i32;
        let leaf = display_name(&field_str(&item, "leaf"));
        let label = display_name(&name);
        let detail = if is_group {
            if leaf.is_empty() {
                "策略组".to_string()
            } else if current {
                format!("当前 · {leaf}")
            } else {
                format!("策略组 · {leaf}")
            }
        } else if current {
            "当前".to_string()
        } else {
            String::new()
        };
        rows.push(VpnNode {
            name: name.into(),
            label: label.into(),
            detail: detail.into(),
            is_group,
            current,
            kind: kind.into(),
            leaf: leaf.into(),
            delay,
        });
    }

    // 默认按延迟从低到高：有效的升序在前，其次超时（0），最后还没测过（-1）
    rows.sort_by_key(|row| match row.delay {
        d if d > 0 => (0, d),
        0 => (1, 0),
        _ => (2, 0),
    });

    let count = rows.len();
    let status =
        if mode == "direct" { "所有流量不经过代理".to_string() } else { format!("{count} 个可选") };
    let selection_text = if selection.is_empty() { mode_label(&mode).to_string() } else { selection };

    g.set_mode(mode.clone().into());
    g.set_group(group.into());
    g.set_selection(selection_text.clone().into());
    g.set_status(status.into());
    g.set_nodes(sync_model(g.get_nodes(), rows));
    g.set_loading(false);
    g.set_busy(false);
    g.set_error("".into());

    // 顺手把底层 VPN 行也校正到控制器的最新状态（切模式后不必等下一次 overview）
    if let Some(line) = vpn_line(&mode, &selection_text, &field_str(v, "active_proxy")) {
        let sys = ui.global::<Sys>();
        sys.set_vpn_ok(true);
        sys.set_vpn_node(line.into());
    }
}

/// 组装「选择方式 · 当前叶子」；direct 模式只显示「直连」。
fn vpn_line(mode: &str, selection: &str, active_proxy: &str) -> Option<String> {
    if mode == "direct" {
        return Some("直连".to_string());
    }
    let leaf = display_name(active_proxy);
    if leaf.is_empty() {
        return None;
    }
    if selection.is_empty() || selection == leaf { Some(leaf) } else { Some(format!("{selection} · {leaf}")) }
}

/// 触发当前顶层策略组测速：mihomo 并发测全组，服务端把更新后的 options 原样返回。
fn test_delay(w: &Weak<App>, demo: bool) {
    let Some(ui) = w.upgrade() else { return };
    let g = ui.global::<Vpn>();
    if g.get_busy() || g.get_loading() || g.get_testing() || g.get_mode() == "direct" {
        return;
    }
    g.set_testing(true);
    g.set_error("".into());

    let mode = g.get_mode().to_string();
    let w2 = w.clone();
    spawn_named("vpn-delay", move || {
        let result = if demo {
            Ok(demo_payload(&mode))
        } else {
            post_json(&format!("{BASE}/mihomo/delay"), &json!({}), DELAY_TIMEOUT)
        };
        let _ = w2.ui_in_event_loop(move |ui| {
            let g = ui.global::<Vpn>();
            g.set_testing(false);
            match result {
                Ok(data) => {
                    apply_options(ui, &data);
                    let g = ui.global::<Vpn>();
                    let count = g.get_nodes().row_count();
                    g.set_status(format!("{count} 个可选 · 已按延迟排序").into());
                }
                Err(e) => {
                    tracing_or_log(&format!("[vpn] 测试延迟失败: {e}"));
                    g.set_error(format!("测试延迟失败：{e}").into());
                }
            }
        });
    });
}

fn set_mode(w: &Weak<App>, mode: String, demo: bool) {
    let Some(ui) = w.upgrade() else { return };
    let g = ui.global::<Vpn>();
    if g.get_busy() || g.get_loading() || g.get_testing() || g.get_mode() == mode {
        return;
    }
    g.set_busy(true);
    g.set_error("".into());

    let w2 = w.clone();
    spawn_named("vpn-mode", move || {
        let result = if demo {
            Ok(())
        } else {
            post_unit(&format!("{BASE}/mihomo/mode"), &json!({ "mode": mode }), ACTION_TIMEOUT)
        };
        let w_ui = w2.clone();
        let _ = w2.ui_in_event_loop(move |ui| {
            if let Err(e) = result {
                tracing_or_log(&format!("[vpn] 切换模式失败: {e}"));
                let g = ui.global::<Vpn>();
                g.set_busy(false);
                g.set_error(format!("切换模式失败：{e}").into());
                return;
            }
            if demo {
                apply_options(ui, &demo_payload(&mode));
            } else {
                // 模式变了，顶层组和列表都可能变（rule→Proxy，global→GLOBAL），重新拉
                load(&w_ui, false);
            }
        });
    });
}

fn pick(w: &Weak<App>, name: String, kind: String, leaf: String, demo: bool) {
    let Some(ui) = w.upgrade() else { return };
    let g = ui.global::<Vpn>();
    if g.get_busy() || g.get_loading() || g.get_testing() {
        return;
    }
    let group = g.get_group().to_string();
    if group.is_empty() {
        return;
    }
    g.set_busy(true);
    g.set_error("".into());

    let w2 = w.clone();
    spawn_named("vpn-select", move || {
        let result = if demo {
            Ok(())
        } else {
            post_unit(
                &format!("{BASE}/mihomo/select"),
                &json!({ "group": group, "name": name }),
                ACTION_TIMEOUT,
            )
        };
        let _ = w2.ui_in_event_loop(move |ui| {
            let g = ui.global::<Vpn>();
            g.set_busy(false);
            match result {
                Ok(()) => {
                    // 乐观更新：选择策略组时显示它的最终叶子，选节点时显示节点本身。
                    let selection = selection_label(&kind);
                    let target = if leaf.is_empty() { display_name(&name) } else { display_name(&leaf) };
                    let line = if selection == target || selection.is_empty() {
                        target
                    } else {
                        format!("{selection} · {target}")
                    };
                    let sys = ui.global::<Sys>();
                    sys.set_vpn_ok(true);
                    sys.set_vpn_node(line.into());
                    g.set_visible(false);
                    g.set_error("".into());
                }
                Err(e) => {
                    tracing_or_log(&format!("[vpn] 切换节点失败: {e}"));
                    g.set_error(format!("切换节点失败：{e}").into());
                }
            }
        });
    });
}

/// 节点展示名：国旗 emoji → ISO 码、去「网址:xxx」；DIRECT/REJECT 用中文。
fn display_name(name: &str) -> String {
    match name {
        "" => String::new(),
        "DIRECT" => "直连".to_string(),
        "REJECT" => "拒绝".to_string(),
        _ => clean_proxy(name),
    }
}

/// 策略组类型 → 选择方式文案（与采集端 selection_label 保持一致）。
fn selection_label(kind: &str) -> &'static str {
    match kind {
        "URLTest" | "url-test" => "自动选择",
        "Fallback" | "fallback" => "故障转移",
        "LoadBalance" | "load-balance" => "负载均衡",
        _ => "手动选择",
    }
}

fn mode_label(mode: &str) -> &'static str {
    match mode {
        "global" => "全局",
        "direct" => "直连",
        _ => "规则",
    }
}

/// 更新订阅：POST /api/mihomo/subscription/update（最长约 1 分钟，后台线程执行）。
fn update_subscription(w: &Weak<App>, demo: bool) {
    let Some(ui) = w.upgrade() else { return };
    let g = ui.global::<Vpn>();
    if g.get_busy() || g.get_testing() || g.get_loading() || g.get_updating() {
        return;
    }
    g.set_updating(true);
    g.set_error("".into());
    g.set_update_msg("".into());
    tracing_or_log("[vpn] 更新订阅 → 请求");

    let w2 = w.clone();
    std::thread::Builder::new()
        .name("vpn-sub-update".into())
        .spawn(move || {
            let result = if demo {
                std::thread::sleep(Duration::from_millis(500));
                Ok(json!({ "output": "演示订阅已同步", "last_update": "" }))
            } else {
                post_json(
                    &format!("{BASE}/mihomo/subscription/update"),
                    &json!({}),
                    Duration::from_secs(65),
                )
            };
            let w_ui = w2.clone();
            let _ = w2.ui_in_event_loop(move |ui| {
                let g = ui.global::<Vpn>();
                g.set_updating(false);
                match result {
                    Ok(v) => {
                        let out = v.get("output").and_then(Value::as_str).unwrap_or("").trim().to_string();
                        let last = v.get("last_update").and_then(Value::as_str).unwrap_or("").to_string();
                        let first = out.lines().next().unwrap_or("").trim();
                        let mut msg = if first.is_empty() {
                            "订阅已更新".to_string()
                        } else {
                            format!("订阅已更新：{first}")
                        };
                        if !last.is_empty() {
                            msg = format!("{msg} · {last}");
                        }
                        tracing_or_log(&format!("[vpn] 更新订阅成功：{msg}"));
                        g.set_update_msg(msg.into());
                        // 拉取更新后的节点/策略组
                        load(&w_ui, demo);
                    }
                    Err(e) => {
                        tracing_or_log(&format!("[vpn] 更新订阅失败: {e}"));
                        g.set_error(format!("更新订阅失败：{e}").into());
                    }
                }
            });
        })
        .ok();
}

fn field_str(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

/// 预览用合成数据：结构与 /api/mihomo/options 一致。
fn demo_payload(mode: &str) -> Value {
    let mut v = match mode {
        "direct" => json!({
            "mode": "direct",
            "group": "",
            "selection": "直连",
            "options": [],
        }),
        "global" => json!({
            "mode": "global",
            "group": "GLOBAL",
            "selection": "手动选择",
            "options": [
                {"name": "DIRECT", "type": "Direct", "group": false, "leaf": "DIRECT", "current": true},
                {"name": "Proxy", "type": "Selector", "group": true, "leaf": "🇭🇰 AA香港5 IPLC", "current": false},
                {"name": "🇸🇬 AA3新加坡 IPLC 支持NF VIP2", "type": "Shadowsocks", "group": false, "leaf": "🇸🇬 AA3新加坡 IPLC 支持NF VIP2", "current": false},
                {"name": "🇺🇲 AA5美国1 IPLC VIP2", "type": "Shadowsocks", "group": false, "leaf": "🇺🇲 AA5美国1 IPLC VIP2", "current": false},
                {"name": "🇯🇵 AA6日本1 IPLC VIP2", "type": "Shadowsocks", "group": false, "leaf": "🇯🇵 AA6日本1 IPLC VIP2", "current": false},
            ],
        }),
        _ => json!({
            "mode": "rule",
            "group": "Proxy",
            "selection": "自动选择",
            "options": [
                {"name": "自动选择", "type": "URLTest", "group": true, "leaf": "🇸🇬 AA3新加坡 IPLC 支持NF VIP2", "current": true},
                {"name": "故障转移", "type": "Fallback", "group": true, "leaf": "🇸🇬 AA1新加坡 IPLC 支持NF VIP2", "current": false},
                {"name": "🇭🇰 AA香港5 IPLC 支持NF VIP2 网址:nnbin.com", "type": "Shadowsocks", "group": false, "leaf": "🇭🇰 AA香港5 IPLC 支持NF VIP2 网址:nnbin.com", "current": false},
                {"name": "🇸🇬 AA1新加坡 IPLC 支持NF VIP2 网址:nnbin.com", "type": "Shadowsocks", "group": false, "leaf": "🇸🇬 AA1新加坡 IPLC 支持NF VIP2 网址:nnbin.com", "current": false},
                {"name": "🇸🇬 AA3新加坡 IPLC 支持NF VIP2 网址:nnbin.com", "type": "Shadowsocks", "group": false, "leaf": "🇸🇬 AA3新加坡 IPLC 支持NF VIP2 网址:nnbin.com", "current": false},
                {"name": "🇺🇲 AA5美国1 IPLC VIP2 网址:nnbin.com", "type": "Shadowsocks", "group": false, "leaf": "🇺🇲 AA5美国1 IPLC VIP2 网址:nnbin.com", "current": false},
                {"name": "🇯🇵 AA6日本1 IPLC VIP2 网址:nnbin.com", "type": "Shadowsocks", "group": false, "leaf": "🇯🇵 AA6日本1 IPLC VIP2 网址:nnbin.com", "current": false},
                {"name": "🇹🇼 AA台湾1 IPLC VIP2 网址:nnbin.com", "type": "Shadowsocks", "group": false, "leaf": "🇹🇼 AA台湾1 IPLC VIP2 网址:nnbin.com", "current": false},
                {"name": "🇰🇷 AA韩国1 IPLC VIP2 网址:nnbin.com", "type": "Shadowsocks", "group": false, "leaf": "🇰🇷 AA韩国1 IPLC VIP2 网址:nnbin.com", "current": false},
                {"name": "🇬🇧 AA英国1 IPLC VIP2 网址:nnbin.com", "type": "Shadowsocks", "group": false, "leaf": "🇬🇧 AA英国1 IPLC VIP2 网址:nnbin.com", "current": false},
            ],
        }),
    };

    // 预览数据补一组固定延迟：0 = 超时，-1 = 未测；用于检查排序和颜色
    let delays: &[i64] =
        if mode == "global" { &[-1, 57, 58, 213, 132] } else { &[50, 89, 57, 50, 58, 213, 132, 88, 0, -1] };
    if let Some(options) = v.get_mut("options").and_then(Value::as_array_mut) {
        for (i, item) in options.iter_mut().enumerate() {
            if let Some(obj) = item.as_object_mut() {
                obj.insert("delay".to_string(), json!(delays.get(i).copied().unwrap_or(-1)));
            }
        }
    }
    v
}

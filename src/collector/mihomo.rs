//! Mihomo / Clash Meta 外部控制器状态采集。
//!
//! 默认读取 `http://192.168.1.110:9090`，可通过 `MIHOMO_CONTROLLER`
//! 覆盖。仅依赖标准库，避免给 5 秒采集循环引入额外异步运行时复杂度。

use super::MihomoInfo;
use serde_json::Value;
use std::collections::HashSet;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

const DEFAULT_CONTROLLER: &str = "http://192.168.1.110:9090";
const SUBSCRIPTION_LAST_UPDATE_PATH: &str = "/etc/mihomo/.last_subscription_update";

pub fn subscription_last_update() -> i64 {
    std::fs::read_to_string(SUBSCRIPTION_LAST_UPDATE_PATH).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0)
}

pub fn collect() -> MihomoInfo {
    let controller = std::env::var("MIHOMO_CONTROLLER")
        .unwrap_or_else(|_| DEFAULT_CONTROLLER.to_string())
        .trim_end_matches('/')
        .to_string();

    match collect_inner(&controller) {
        Ok(mut info) => {
            info.available = true;
            info.controller = controller;
            info
        }
        Err(e) => MihomoInfo { available: false, controller, error: e, ..Default::default() },
    }
}

fn collect_inner(controller: &str) -> Result<MihomoInfo, String> {
    let configs = get_json(controller, "/configs")?;
    let proxies = get_json(controller, "/proxies")?;
    let connections = get_json(controller, "/connections")?;
    let version = get_json(controller, "/version").unwrap_or(Value::Null);

    let proxy_map = proxies
        .get("proxies")
        .and_then(Value::as_object)
        .ok_or_else(|| "mihomo /proxies missing proxies".to_string())?;

    let mode = str_field(&configs, "mode");
    let path = resolve_active_proxy(proxy_map, &mode);

    Ok(MihomoInfo {
        available: true,
        controller: controller.to_string(),
        version: str_field(&version, "version"),
        mode,
        tun_enabled: configs.get("tun").and_then(|tun| tun.get("enable")).and_then(Value::as_bool).unwrap_or(false),
        root_group: path.root_group,
        active_group: path.active_group,
        selection: path.selection,
        selection_label: path.selection_label,
        active_proxy: path.active_proxy,
        proxy_chain: path.proxy_chain,
        connection_count: connections.get("connections").and_then(Value::as_array).map(Vec::len).unwrap_or(0),
        upload_total: connections.get("uploadTotal").and_then(Value::as_u64).unwrap_or(0),
        download_total: connections.get("downloadTotal").and_then(Value::as_u64).unwrap_or(0),
        subscription_last_update: subscription_last_update(),
        error: String::new(),
    })
}

/// 从“规则实际使用的顶层策略组”到叶子节点的解析结果。
#[derive(Debug, Default, PartialEq)]
struct ActivePath {
    /// 规则实际使用的顶层组（如 `Proxy`；全局模式下为 `GLOBAL`）
    root_group: String,
    /// 做出最终选择的组：直接选节点时即顶层组，选自动/故障转移时为对应子组
    active_group: String,
    /// 链路终点（叶子节点名）
    active_proxy: String,
    /// 从顶层组到叶子节点的完整链路
    proxy_chain: Vec<String>,
    /// 选择方式：manual / auto / fallback / load-balance / direct / unknown
    selection: String,
    /// 选择方式的展示文案
    selection_label: String,
}

fn resolve_active_proxy(proxy_map: &serde_json::Map<String, Value>, mode: &str) -> ActivePath {
    if mode.eq_ignore_ascii_case("direct") {
        return ActivePath {
            active_proxy: "DIRECT".to_string(),
            selection: "direct".to_string(),
            selection_label: "直连".to_string(),
            ..Default::default()
        };
    }

    let start = pick_root_group(proxy_map, mode);
    if start.is_empty() {
        return ActivePath::default();
    }

    let mut path = ActivePath { root_group: start.clone(), ..Default::default() };
    let mut current = start;
    let mut seen = HashSet::new();

    loop {
        if !seen.insert(current.clone()) {
            break;
        }
        path.proxy_chain.push(current.clone());

        let Some(proxy) = proxy_map.get(&current) else {
            // 上一轮 now 指向不在 proxies 表里的名字：按叶子节点处理
            path.active_proxy = current;
            break;
        };
        if !is_group(proxy) {
            path.active_proxy = current;
            break;
        }

        // 先按本组类型记录选择方式：空组没有 now 时也能显示「自动选择」而不是上一层的「手动选择」
        let (selection, label) = selection_of(&str_field(proxy, "type"));
        path.active_group = current.clone();
        path.selection = selection.to_string();
        path.selection_label = label.to_string();

        // 空组：停在组本身，避免整条链路被当成空
        let Some(now) = proxy.get("now").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
            path.active_proxy = current;
            break;
        };
        current = now.to_string();
    }

    if path.selection.is_empty() {
        path.selection = "unknown".to_string();
        path.selection_label = "未知".to_string();
    }
    path
}

/// 规则实际使用的顶层组：没有被任何其它组（GLOBAL 除外）收录为成员。
///
/// 订阅常见结构是 `Proxy`（select）→ `自动选择`（url-test）/ `故障转移`（fallback）
/// → 节点。旧逻辑把 `故障转移` 排在第一优先级，于是面板显示 fallback 的当前节点，
/// 而不是用户在 `Proxy` 里真正选中的节点。
fn pick_root_group(proxy_map: &serde_json::Map<String, Value>, mode: &str) -> String {
    if mode.eq_ignore_ascii_case("global") && proxy_map.contains_key("GLOBAL") {
        return "GLOBAL".to_string();
    }

    // GLOBAL 的 all 收录了所有组，不能拿它判断“是否被嵌套”。
    let mut nested: HashSet<&str> = HashSet::new();
    for (name, proxy) in proxy_map {
        if name == "GLOBAL" || !is_group(proxy) {
            continue;
        }
        if let Some(all) = proxy.get("all").and_then(Value::as_array) {
            nested.extend(all.iter().filter_map(Value::as_str));
        }
    }

    let mut roots: Vec<&String> = proxy_map
        .iter()
        .filter(|(name, proxy)| name.as_str() != "GLOBAL" && is_group(proxy) && !nested.contains(name.as_str()))
        .map(|(name, _)| name)
        .collect();

    // 名字优先：订阅换名也能认出主选择组
    const PREFERRED: &[&str] = &["Proxy", "节点选择", "🚀 节点选择", "代理", "PROXY", "选择代理", "主节点", "手动选择"];
    for pref in PREFERRED {
        if let Some(name) = roots.iter().find(|name| name.as_str() == *pref) {
            return (*name).clone();
        }
    }

    // 多个顶层组（如再加「漏网之鱼」）时，主选择组通常是成员最多的那个
    roots.sort_by_key(|name| std::cmp::Reverse(group_size(proxy_map.get(*name))));
    if let Some(name) = roots.first() {
        return (*name).clone();
    }

    // 极端兜底（全部组互相嵌套 / 只有 GLOBAL）：按优先名再找一次
    for pref in PREFERRED {
        if let Some((name, _)) = proxy_map.iter().find(|(name, proxy)| name.as_str() == *pref && is_group(proxy)) {
            return name.clone();
        }
    }
    proxy_map.iter().find(|(_, proxy)| is_group(proxy)).map(|(name, _)| name.clone()).unwrap_or_default()
}

fn group_size(proxy: Option<&Value>) -> usize {
    proxy.and_then(|p| p.get("all")).and_then(Value::as_array).map(Vec::len).unwrap_or(0)
}

/// 策略组类型 → (机器标识, 展示文案)。
fn selection_of(kind: &str) -> (&'static str, &'static str) {
    match kind {
        "Selector" | "select" => ("manual", "手动选择"),
        "URLTest" | "url-test" => ("auto", "自动选择"),
        "Fallback" | "fallback" => ("fallback", "故障转移"),
        "LoadBalance" | "load-balance" => ("load-balance", "负载均衡"),
        _ => ("unknown", "其他"),
    }
}

fn is_group(proxy: &Value) -> bool {
    proxy.get("all").and_then(Value::as_array).is_some()
}

fn str_field(value: &Value, key: &str) -> String {
    value.get(key).and_then(Value::as_str).unwrap_or_default().to_string()
}

/// 带超时的 TCP 连接。
///
/// **绝对不要用 `TcpStream::connect`**：它没有超时。2026-11-18 实测开机时
/// （WiFi 还没起来）采集线程卡在 connect 里 `wait_woken`，整个服务停摆
/// 2 分 22 秒 —— API 全部超时、面板不刷新、连带触摸被 `EVIOCGRAB` 独占不释放。
fn connect_with_timeout(host: &str, port: u16, budget: Duration) -> Result<TcpStream, String> {
    use std::net::{SocketAddr, ToSocketAddrs};
    let addrs: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("resolve mihomo {}:{} failed: {}", host, port, e))?
        .collect();
    let mut last_err = format!("no address for {}:{}", host, port);
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, budget) {
            Ok(stream) => return Ok(stream),
            Err(e) => last_err = format!("{}", e),
        }
    }
    Err(format!("connect mihomo {}:{} failed: {}", host, port, last_err))
}

fn get_json(controller: &str, path: &str) -> Result<Value, String> {
    let (host, port, base_path) = parse_http_url(controller)?;
    let full_path = if base_path == "/" { path.to_string() } else { format!("{}{}", base_path, path) };
    let mut stream = connect_with_timeout(&host, port, Duration::from_millis(900))?;
    stream.set_read_timeout(Some(Duration::from_millis(900))).map_err(|e| format!("set read timeout failed: {}", e))?;
    stream
        .set_write_timeout(Some(Duration::from_millis(900)))
        .map_err(|e| format!("set write timeout failed: {}", e))?;

    let req = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nAccept: application/json\r\nConnection: close\r\n\r\n",
        full_path, host
    );
    stream.write_all(req.as_bytes()).map_err(|e| format!("request mihomo {} failed: {}", path, e))?;

    let mut resp = String::new();
    stream.read_to_string(&mut resp).map_err(|e| format!("read mihomo {} failed: {}", path, e))?;

    let (head, body) = resp.split_once("\r\n\r\n").ok_or_else(|| format!("invalid mihomo response for {}", path))?;
    if !head.starts_with("HTTP/1.1 200") && !head.starts_with("HTTP/1.0 200") {
        return Err(format!("mihomo {} returned {}", path, head.lines().next().unwrap_or("")));
    }

    let body = if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        decode_chunked_body(body)?
    } else {
        body.to_string()
    };

    serde_json::from_str(&body).map_err(|e| format!("parse mihomo {} failed: {}", path, e))
}

fn decode_chunked_body(body: &str) -> Result<String, String> {
    let bytes = body.as_bytes();
    let mut pos = 0usize;
    let mut decoded = Vec::new();

    loop {
        let line_end = find_crlf(bytes, pos).ok_or_else(|| "invalid chunked mihomo response".to_string())?;
        let size_line =
            std::str::from_utf8(&bytes[pos..line_end]).map_err(|e| format!("invalid chunk size encoding: {}", e))?;
        let size_hex = size_line.split(';').next().unwrap_or(size_line).trim();
        let size = usize::from_str_radix(size_hex, 16).map_err(|_| format!("invalid chunk size: {}", size_hex))?;
        pos = line_end + 2;

        if size == 0 {
            break;
        }
        if bytes.len() < pos + size + 2 {
            return Err("truncated chunked mihomo response".to_string());
        }

        decoded.extend_from_slice(&bytes[pos..pos + size]);
        pos += size;
        if bytes.get(pos..pos + 2) != Some(b"\r\n") {
            return Err("invalid chunk terminator".to_string());
        }
        pos += 2;
    }

    String::from_utf8(decoded).map_err(|e| format!("invalid mihomo json utf8: {}", e))
}

fn find_crlf(bytes: &[u8], from: usize) -> Option<usize> {
    bytes.get(from..)?.windows(2).position(|w| w == b"\r\n").map(|idx| from + idx)
}

fn parse_http_url(url: &str) -> Result<(String, u16, String), String> {
    let rest = url.strip_prefix("http://").ok_or_else(|| "MIHOMO_CONTROLLER only supports http:// URLs".to_string())?;
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    let (host, port) = if let Some((host, port)) = authority.split_once(':') {
        let port = port.parse::<u16>().map_err(|_| format!("invalid mihomo port: {}", port))?;
        (host.to_string(), port)
    } else {
        (authority.to_string(), 80)
    };
    if host.is_empty() {
        return Err("mihomo host is empty".to_string());
    }
    Ok((host, port, format!("/{}", path.trim_matches('/'))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 设备上的真实结构：Proxy(select) 里放 自动选择(url-test)/故障转移(fallback)/节点
    fn demo_map() -> serde_json::Map<String, Value> {
        json!({
            "GLOBAL": {"type": "Selector", "now": "DIRECT",
                       "all": ["DIRECT", "Proxy", "自动选择", "故障转移", "HK", "SG1", "SG2"]},
            "Proxy": {"type": "Selector", "now": "HK",
                      "all": ["自动选择", "故障转移", "HK", "SG1"]},
            "自动选择": {"type": "URLTest", "now": "SG1", "all": ["HK", "SG1", "SG2"]},
            "故障转移": {"type": "Fallback", "now": "SG2", "all": ["SG1", "SG2"]},
            "DIRECT": {"type": "Direct"},
            "HK": {"type": "Shadowsocks"},
            "SG1": {"type": "Shadowsocks"},
            "SG2": {"type": "Shadowsocks"},
        })
        .as_object()
        .unwrap()
        .clone()
    }

    #[test]
    fn follows_manual_selection_in_root_selector() {
        let path = resolve_active_proxy(&demo_map(), "rule");
        // 回归：故障转移 也存在于表里，但用户实际选的是 Proxy 里的 HK
        assert_eq!(path.root_group, "Proxy");
        assert_eq!(path.active_group, "Proxy");
        assert_eq!(path.active_proxy, "HK");
        assert_eq!(path.selection, "manual");
        assert_eq!(path.selection_label, "手动选择");
        assert_eq!(path.proxy_chain, ["Proxy", "HK"]);
    }

    #[test]
    fn follows_auto_select_subgroup() {
        let mut map = demo_map();
        map.get_mut("Proxy").unwrap()["now"] = json!("自动选择");

        let path = resolve_active_proxy(&map, "rule");
        assert_eq!(path.root_group, "Proxy");
        assert_eq!(path.active_group, "自动选择");
        assert_eq!(path.active_proxy, "SG1");
        assert_eq!(path.selection, "auto");
        assert_eq!(path.selection_label, "自动选择");
        assert_eq!(path.proxy_chain, ["Proxy", "自动选择", "SG1"]);
    }

    #[test]
    fn follows_fallback_subgroup() {
        let mut map = demo_map();
        map.get_mut("Proxy").unwrap()["now"] = json!("故障转移");

        let path = resolve_active_proxy(&map, "rule");
        assert_eq!(path.active_group, "故障转移");
        assert_eq!(path.active_proxy, "SG2");
        assert_eq!(path.selection, "fallback");
        assert_eq!(path.selection_label, "故障转移");
        assert_eq!(path.proxy_chain, ["Proxy", "故障转移", "SG2"]);
    }

    #[test]
    fn global_mode_starts_from_global_group() {
        let mut map = demo_map();
        map.get_mut("GLOBAL").unwrap()["now"] = json!("自动选择");

        let path = resolve_active_proxy(&map, "global");
        assert_eq!(path.root_group, "GLOBAL");
        assert_eq!(path.active_group, "自动选择");
        assert_eq!(path.active_proxy, "SG1");
        assert_eq!(path.selection, "auto");
        assert_eq!(path.proxy_chain, ["GLOBAL", "自动选择", "SG1"]);
    }

    #[test]
    fn direct_mode_reports_direct() {
        let path = resolve_active_proxy(&demo_map(), "direct");
        assert_eq!(path.active_proxy, "DIRECT");
        assert_eq!(path.selection, "direct");
        assert_eq!(path.selection_label, "直连");
        assert!(path.proxy_chain.is_empty());
    }
}

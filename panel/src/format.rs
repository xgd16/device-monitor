//! 面板展示格式化与图形路径生成（无 Slint 状态依赖，可独立单测）。

use serde_json::Value;

use crate::api::{jb, js};

// ────────────────────────── 格式化 ──────────────────────────

pub(crate) fn fmt_speed(bps: f64) -> String {
    let bps = bps.max(0.0);
    if bps >= 1_048_576.0 {
        format!("{:.1} MB/s", bps / 1_048_576.0)
    } else if bps >= 1024.0 {
        format!("{:.0} KB/s", bps / 1024.0)
    } else {
        format!("{:.0} B/s", bps)
    }
}

pub(crate) fn fmt_tokens(n: i64) -> String {
    let v = n as f64;
    if v >= 1e8 {
        format!("{:.2}亿", v / 1e8)
    } else if v >= 1e7 {
        format!("{:.0}万", v / 1e4)
    } else if v >= 1e4 {
        format!("{:.1}万", v / 1e4)
    } else {
        format!("{n}")
    }
}

pub(crate) fn fmt_mb(mb: i64) -> String {
    if mb >= 1024 { format!("{:.1} GB", mb as f64 / 1024.0) } else { format!("{mb} MB") }
}

pub(crate) fn fmt_uptime(secs: i64) -> String {
    let d = secs / 86400;
    let h = (secs % 86400) / 3600;
    let m = (secs % 3600) / 60;
    if d > 0 {
        format!("{d}天{h}时{m}分")
    } else if h > 0 {
        format!("{h}时{m}分")
    } else {
        format!("{m}分")
    }
}

/// 复用 TUI 已验证的代理名清洗：国旗 emoji → ISO 码、去变体选择符与「网址:」段。
pub(crate) fn clean_proxy(name: &str) -> String {
    let mut out = String::new();
    let mut chars = name.chars().peekable();
    while let Some(c) = chars.next() {
        if ('\u{1F1E6}'..='\u{1F1FF}').contains(&c) {
            if let Some(&n) = chars.peek()
                && ('\u{1F1E6}'..='\u{1F1FF}').contains(&n)
            {
                out.push(char::from_u32(c as u32 - 0x1F1E6 + 65).unwrap_or('?'));
                out.push(char::from_u32(n as u32 - 0x1F1E6 + 65).unwrap_or('?'));
                chars.next();
                continue;
            }
            continue;
        }
        if c == '\u{FE0F}' || c == '\u{200D}' {
            continue;
        }
        out.push(c);
    }
    // 订阅节点名常带「网址:xxx」推广尾巴，先整段摘掉，别挤占真正的节点名
    if let Some(pos) = out.find("网址:").or_else(|| out.find("网址：")) {
        let cut = out[pos..].find(' ').map(|e| pos + e).unwrap_or(out.len());
        out.replace_range(pos..cut, "");
    }
    if let Some(pos) = out.find("://") {
        let tail = &out[pos..];
        let cut = tail.find(' ').map(|e| pos + e).unwrap_or(out.len());
        out = format!("{}{}", out[..pos].trim_end(), &out[cut..]);
    }
    out.trim().to_string()
}

/// 面板 VPN 行的节点文案：`选择方式 · 节点名`。
///
/// 选择方式来自采集端对策略组的解析：手动选择 / 自动选择 / 故障转移 / 负载均衡。
/// 两者同名（如 direct 模式的「直连」）时只显示一次，避免「直连 · 直连」。
pub(crate) fn vpn_node_text(mihomo: &Value) -> String {
    if !jb(mihomo, "available") {
        return "未连接".to_string();
    }
    let mut name = clean_proxy(&js(mihomo, "active_proxy"));
    name = match name.as_str() {
        "DIRECT" => "直连".to_string(),
        "REJECT" => "拒绝".to_string(),
        _ => name,
    };
    let label = js(mihomo, "selection_label");
    if name.is_empty() {
        return if label.is_empty() { "--".to_string() } else { label };
    }
    if label.is_empty() || label == name {
        return name;
    }
    format!("{label} · {name}")
}

// ────────────────────────── 图形路径生成 ──────────────────────────

/// 折线 Path commands（值自动按 max 缩放到盒高，底部留 2px）。
pub(crate) fn polyline(vals: &[f32], w: f32, h: f32, col: &str) -> (String, String) {
    let n = vals.len();
    if n < 2 {
        return (String::new(), String::new());
    }
    let max = (vals.iter().cloned().fold(1.0f32, f32::max) * 1.15).max(1.0);
    let step = (w - 6.0) / (n - 1) as f32;
    let mut pts = String::new();
    for (i, v) in vals.iter().enumerate() {
        let x = 3.0 + i as f32 * step;
        let y = h - 2.0 - (v.max(0.0) / max).clamp(0.0, 1.0) * (h - 6.0);
        pts.push_str(&if i == 0 { format!("M {x:.1} {y:.1} ") } else { format!("L {x:.1} {y:.1} ") });
    }
    let line = pts.trim().to_string();
    let area = format!("{line} L {:.1} {:.1} L 3.0 {:.1} Z", w - 3.0, h - 1.0, h - 1.0);
    let _ = col;
    (line, area)
}

/// 环形仪表值弧（120x120 盒，圆心 60,60 半径 53，12 点起顺时针）。
pub(crate) fn ring_arc(pct: f64) -> String {
    let p = (pct / 100.0).clamp(0.0, 1.0);
    if p <= 0.004 {
        return String::new();
    }
    let full = p >= 0.996;
    let theta = if full { std::f64::consts::TAU - 0.02 } else { p * std::f64::consts::TAU };
    let x = 60.0 + 53.0 * theta.sin();
    let y = 60.0 - 53.0 * theta.cos();
    let large = if theta > std::f64::consts::PI { 1 } else { 0 };
    format!("M 60 7 A 53 53 0 {large} 1 {x:.2} {y:.2}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn speed_formatting_switches_units() {
        assert_eq!(fmt_speed(512.0), "512 B/s");
        assert_eq!(fmt_speed(2048.0), "2 KB/s");
        assert_eq!(fmt_speed(2.0 * 1_048_576.0), "2.0 MB/s");
        assert_eq!(fmt_speed(-1.0), "0 B/s");
    }

    #[test]
    fn token_and_size_formatting() {
        assert_eq!(fmt_tokens(999), "999");
        assert_eq!(fmt_tokens(12_345), "1.2万");
        assert_eq!(fmt_tokens(250_000_000), "2.50亿");
        assert_eq!(fmt_mb(512), "512 MB");
        assert_eq!(fmt_mb(2048), "2.0 GB");
        assert_eq!(fmt_uptime(3 * 86400 + 4 * 3600 + 5 * 60), "3天4时5分");
    }

    #[test]
    fn clean_proxy_rewrites_flag_and_removes_promo() {
        assert_eq!(clean_proxy("🇸🇬 新加坡 01 网址:example.com 备注"), "SG 新加坡 01  备注");
        assert_eq!(clean_proxy("  HK  https://example.com x"), "HK  https x");
    }

    #[test]
    fn vpn_node_text_marks_direct_and_unavailable() {
        let direct = json!({"available": true, "active_proxy": "DIRECT", "selection_label": "直连"});
        assert_eq!(vpn_node_text(&direct), "直连");
        let off = json!({"available": false});
        assert_eq!(vpn_node_text(&off), "未连接");
    }

    #[test]
    fn chart_paths_handle_empty_and_full_values() {
        assert_eq!(polyline(&[], 508.0, 80.0, ""), (String::new(), String::new()));
        let (line, area) = polyline(&[1.0, 2.0, 3.0], 508.0, 80.0, "");
        assert!(line.starts_with("M "), "折线应以 M 开头");
        assert!(area.ends_with(" Z"), "面积路径应闭合");
        assert!(ring_arc(0.0).is_empty());
        assert!(ring_arc(100.0).starts_with("M 60 7 A 53 53"));
    }
}

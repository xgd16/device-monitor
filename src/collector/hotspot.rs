//! 热点（perseus-hotspot）状态采集与开关控制。
//!
//! 热点由设备上的独立 systemd 服务 `perseus-hotspot.service` 管理
//! （`/etc/perseus-hotspot/*` + `/usr/local/sbin/perseus-hotspot`）：
//! - 状态：`systemctl is-active/is-enabled`、`iw dev ap0 info`、hostapd.conf、dnsmasq 租约
//! - 开关：开 = 预检上游 `wlan0` 已连接且信道 149 → `systemctl enable` + `start`；
//!   关 = `systemctl disable --now`（脚本 cleanup 清理 ap0 / nft / 策略路由）

use super::{HotspotClient, HotspotInfo};
use std::fs;
use std::path::Path;
use std::time::Duration;

const SERVICE: &str = "perseus-hotspot";
const IFACE: &str = "ap0";
const UPSTREAM: &str = "wlan0";
const EXPECTED_CHANNEL: &str = "149";
const HOSTAPD_CONF: &str = "/etc/perseus-hotspot/hostapd.conf";
const LEASES_FILE: &str = "/run/perseus-hotspot/dnsmasq.leases";
const HOTSPOT_IP: &str = "10.42.0.1/24";

fn command_path(candidates: &[&str]) -> String {
    candidates
        .iter()
        .find(|path| path.contains('/') && Path::new(path).exists())
        .or_else(|| candidates.last())
        .unwrap_or(&"")
        .to_string()
}

fn iw_cmd() -> String {
    command_path(&["/usr/sbin/iw", "/sbin/iw", "/usr/bin/iw", "/bin/iw", "iw"])
}

fn timeout_program() -> Option<String> {
    ["/usr/bin/timeout", "/bin/timeout"].into_iter().find(|path| Path::new(path).exists()).map(str::to_string)
}

/// 带超时执行命令，返回 `(是否成功, stdout)`；启动失败返回 `None`。
fn run_capture(program: &str, args: &[&str], timeout_secs: u64) -> Option<(bool, String)> {
    let mut cmd = if let Some(timeout) = timeout_program() {
        let mut c = std::process::Command::new(timeout);
        c.arg(timeout_secs.to_string()).arg(program).args(args);
        c
    } else {
        let mut c = std::process::Command::new(program);
        c.args(args);
        c
    };
    let out = cmd.output().ok()?;
    Some((out.status.success(), String::from_utf8_lossy(&out.stdout).trim().to_string()))
}

/// 带超时执行命令；失败时把 stderr（没有则 stdout）作为错误带回面板显示。
fn run_checked(program: &str, args: &[&str], timeout_secs: u64) -> Result<String, String> {
    let mut cmd = if let Some(timeout) = timeout_program() {
        let mut c = std::process::Command::new(timeout);
        c.arg(timeout_secs.to_string()).arg(program).args(args);
        c
    } else {
        let mut c = std::process::Command::new(program);
        c.args(args);
        c
    };
    let out = cmd.output().map_err(|e| format!("执行 {program} 失败: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if !out.status.success() {
        let msg = if stderr.is_empty() { stdout } else { stderr };
        let msg = if msg.is_empty() { format!("退出码 {:?}", out.status.code()) } else { msg };
        return Err(msg);
    }
    Ok(stdout)
}

fn unit_state(unit: &str) -> String {
    run_capture("systemctl", &["is-active", unit], 5)
        .map(|(_, stdout)| stdout)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string())
}

fn unit_enabled(unit: &str) -> bool {
    run_capture("systemctl", &["is-enabled", unit], 5).map(|(ok, stdout)| ok && stdout == "enabled").unwrap_or(false)
}

fn iface_exists(iface: &str) -> bool {
    run_capture(&iw_cmd(), &["dev", iface, "info"], 3).map(|(ok, _)| ok).unwrap_or(false)
}

/// 上游 `wlan0` 是否已连接（`iw dev wlan0 link` 输出包含 `Connected to`）。
fn upstream_connected() -> bool {
    run_capture(&iw_cmd(), &["dev", UPSTREAM, "link"], 3)
        .map(|(ok, stdout)| ok && stdout.contains("Connected to"))
        .unwrap_or(false)
}

/// 从 `iw dev wlan0 info` 输出解析当前信道：`channel 149 (5745 MHz), ...`。
fn parse_iw_channel(text: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let rest = line.trim().strip_prefix("channel ")?;
        rest.split_whitespace().next().map(str::to_string)
    })
}

fn upstream_channel() -> Option<String> {
    run_capture(&iw_cmd(), &["dev", UPSTREAM, "info"], 3)
        .filter(|(ok, _)| *ok)
        .and_then(|(_, stdout)| parse_iw_channel(&stdout))
}

/// 解析 hostapd / dnsmasq 一类的 `key=value` 配置（忽略注释行）。
fn parse_conf_value(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let line = line.trim();
        if line.starts_with('#') {
            return None;
        }
        let (k, v) = line.split_once('=')?;
        (k.trim() == key).then(|| v.trim().to_string())
    })
}

fn conf_value(key: &str) -> Option<String> {
    let text = fs::read_to_string(HOSTAPD_CONF).ok()?;
    parse_conf_value(&text, key)
}

/// 解析 dnsmasq 租约文件：`<expiry> <mac> <ip> <hostname> <clientid>`。
fn parse_leases(text: &str) -> Vec<HotspotClient> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let _expires = fields.next()?;
            let mac = fields.next()?.to_string();
            let ip = fields.next()?.to_string();
            let hostname = fields.next().unwrap_or("*");
            let hostname = if hostname == "*" { String::new() } else { hostname.to_string() };
            Some(HotspotClient { ip, mac, hostname })
        })
        .collect()
}

/// 非 active 状态下的原因提示（纯函数便于单测）。
fn hotspot_hint(state: &str, ap_up: bool, upstream_ok: bool, channel: Option<&str>) -> String {
    if !upstream_ok {
        return "上游 WiFi 未连接，热点暂不可用".to_string();
    }
    if let Some(channel) = channel
        && channel != EXPECTED_CHANNEL
    {
        return format!("上游 WiFi 信道 {channel}，热点需要信道 {EXPECTED_CHANNEL}");
    }
    match state {
        "active" if !ap_up => "热点启动中…".to_string(),
        "activating" | "reloading" | "refreshing" => "热点启动中…".to_string(),
        "failed" => "热点服务启动失败".to_string(),
        "inactive" | "deactivating" => "热点未运行".to_string(),
        _ => String::new(),
    }
}

/// 采集热点状态（服务、配置、租约）。
pub fn get_hotspot_info() -> HotspotInfo {
    let state = unit_state(SERVICE);
    let enabled = unit_enabled(SERVICE);
    let ap_up = iface_exists(IFACE);
    let active = state == "active" && ap_up;
    // 停止后租约文件可能残留旧记录，未广播时统一返回空列表
    let mut clients =
        if active { fs::read_to_string(LEASES_FILE).map(|t| parse_leases(&t)).unwrap_or_default() } else { Vec::new() };
    clients.sort_by(|a, b| a.ip.cmp(&b.ip));
    let hint = if active {
        String::new()
    } else if enabled || matches!(state.as_str(), "activating" | "failed") {
        hotspot_hint(&state, ap_up, upstream_connected(), upstream_channel().as_deref())
    } else {
        String::new()
    };
    HotspotInfo {
        enabled,
        active,
        state,
        ssid: conf_value("ssid").unwrap_or_default(),
        password: conf_value("wpa_passphrase").unwrap_or_default(),
        channel: conf_value("channel").unwrap_or_default(),
        iface: IFACE.to_string(),
        ip: HOTSPOT_IP.to_string(),
        clients,
        hint,
    }
}

/// 开关热点。开 = 预检上游后 `systemctl enable` + `start`；关 = `systemctl disable --now`。
pub fn set_hotspot_enabled(enabled: bool) -> Result<(), String> {
    if enabled {
        if !upstream_connected() {
            return Err("上游 WiFi 未连接，无法开启热点".to_string());
        }
        let channel = upstream_channel().ok_or_else(|| "无法读取上游 WiFi 信道".to_string())?;
        if channel != EXPECTED_CHANNEL {
            return Err(format!("上游 WiFi 信道 {channel}，热点需要信道 {EXPECTED_CHANNEL}"));
        }
        run_checked("systemctl", &["enable", SERVICE], 10).map_err(|e| format!("启用热点自启失败: {e}"))?;
        run_checked("systemctl", &["start", SERVICE], 20).map_err(|e| format!("启动热点失败: {e}"))?;
        // Type=simple 的 start 立即返回；等 ap0 出现再返回，面板回读即可拿到 active。
        for _ in 0..15 {
            if iface_exists(IFACE) {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        Ok(())
    } else {
        run_checked("systemctl", &["disable", "--now", SERVICE], 25).map_err(|e| format!("关闭热点失败: {e}"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_hostapd_conf_values() {
        let text = "interface=ap0\nssid=ubuntu_net\nwpa_passphrase=secret\nchannel=149\n# ssid=ignored\n";
        assert_eq!(parse_conf_value(text, "ssid").as_deref(), Some("ubuntu_net"));
        assert_eq!(parse_conf_value(text, "wpa_passphrase").as_deref(), Some("secret"));
        assert_eq!(parse_conf_value(text, "channel").as_deref(), Some("149"));
        assert_eq!(parse_conf_value(text, "missing"), None);
    }

    #[test]
    fn parse_leases_reads_ip_mac_hostname() {
        let text = "1767000000 1e:02:a5:68:89:78 10.42.0.94 iPhone *\n\
                    1767000000 aa:bb:cc:dd:ee:ff 10.42.0.55 * *\n";
        let rows = parse_leases(text);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].ip, "10.42.0.94");
        assert_eq!(rows[0].mac, "1e:02:a5:68:89:78");
        assert_eq!(rows[0].hostname, "iPhone");
        assert_eq!(rows[1].hostname, "");
    }

    #[test]
    fn parse_iw_channel_from_info_output() {
        let text = "Interface wlan0\n\tifindex 3\n\tssid net_5g\n\ttype managed\n\
                    \tchannel 149 (5745 MHz), width: 80 MHz, center1: 5775 MHz\n";
        assert_eq!(parse_iw_channel(text).as_deref(), Some("149"));
        assert_eq!(parse_iw_channel("Interface wlan0\n\ttype managed\n"), None);
    }

    #[test]
    fn hint_explains_inactive_states() {
        assert_eq!(hotspot_hint("active", true, true, Some("149")), "");
        assert!(hotspot_hint("inactive", false, false, None).contains("未连接"));
        assert!(hotspot_hint("inactive", false, true, Some("36")).contains("149"));
        assert_eq!(hotspot_hint("activating", false, true, Some("149")), "热点启动中…");
        assert_eq!(hotspot_hint("failed", false, true, Some("149")), "热点服务启动失败");
    }
}

//! 本机 HTTP API 客户端与 JSON 解析辅助。
//!
//! 所有面板到本机服务的请求统一经过这里：
//! - 统一解析 `{code, data}` / `{code, error}` 信封；
//! - 使用 `serde` 序列化请求体，避免手拼 JSON；
//! - 用 [`ApiError`] 保留 URL 与底层错误上下文，UI 层只负责展示文案。

use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};
use thiserror::Error;

use crate::config::{BASE, MIN_BRIGHTNESS};

/// 默认 HTTP 超时（秒）；长耗时操作单独传入超时。
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(4);

/// 面板 API 调用错误。
#[derive(Debug, Error)]
pub(crate) enum ApiError {
    /// 连接/发送失败。
    #[error("{url}: {source}")]
    Request { url: String, source: Box<ureq::Error> },
    /// 读取响应体失败。
    #[error("读取 {url} 响应失败：{source}")]
    Response { url: String, source: std::io::Error },
    /// JSON 解析失败。
    #[error("解析 {url} 响应失败：{source}")]
    Decode { url: String, source: serde_json::Error },
    /// 请求体序列化失败。
    #[error("编码请求体失败：{0}")]
    Encode(serde_json::Error),
    /// 服务端返回 `code != 0`。
    #[error("{url} 返回错误：{message}")]
    Envelope { url: String, message: String },
}

pub(crate) fn jf(v: &Value, k: &str) -> f64 {
    v.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0)
}

pub(crate) fn ji(v: &Value, k: &str) -> i64 {
    v.get(k).and_then(|x| x.as_i64()).unwrap_or(0)
}

pub(crate) fn js(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

pub(crate) fn jb(v: &Value, k: &str) -> bool {
    v.get(k).and_then(|x| x.as_bool()).unwrap_or(false)
}

/// 解析统一响应信封，返回 `data`；`code != 0` 时提取 `error` 或原文作为错误信息。
pub(crate) fn parse_envelope(url: &str, text: &str) -> Result<Value, ApiError> {
    let v: Value = serde_json::from_str(text).map_err(|source| ApiError::Decode { url: url.into(), source })?;
    if v.get("code").and_then(|c| c.as_i64()).unwrap_or(-1) != 0 {
        let message = v.get("error").and_then(|e| e.as_str()).unwrap_or(text).to_string();
        return Err(ApiError::Envelope { url: url.into(), message });
    }
    Ok(v.get("data").cloned().unwrap_or(Value::Null))
}

/// 统一响应包装 `{code, data}`；XTokenHub 与 device-monitor 同构。
pub(crate) fn fetch_json(url: &str) -> Result<Value, ApiError> {
    fetch_json_timeout(url, DEFAULT_TIMEOUT)
}

/// 同上，但允许调用方指定超时（WiFi 扫描 ~3s、连接最长 45s，4s 默认值不够）。
pub(crate) fn fetch_json_timeout(url: &str, timeout: Duration) -> Result<Value, ApiError> {
    let resp = ureq::get(url)
        .timeout(timeout)
        .call()
        .map_err(|source| ApiError::Request { url: url.into(), source: Box::new(source) })?;
    let text = resp.into_string().map_err(|source| ApiError::Response { url: url.into(), source })?;
    parse_envelope(url, &text)
}

/// 向本机 API 发送 JSON POST，返回响应中的 `data`。
pub(crate) fn post_json<T: Serialize>(url: &str, body: &T, timeout: Duration) -> Result<Value, ApiError> {
    let body = serde_json::to_string(body).map_err(ApiError::Encode)?;
    let resp = ureq::post(url)
        .timeout(timeout)
        .set("Content-Type", "application/json")
        .send_string(&body)
        .map_err(|source| ApiError::Request { url: url.into(), source: Box::new(source) })?;
    let text = resp.into_string().map_err(|source| ApiError::Response { url: url.into(), source })?;
    parse_envelope(url, &text)
}

/// 发送不关心响应 `data` 的 POST。
pub(crate) fn post_unit<T: Serialize>(url: &str, body: &T, timeout: Duration) -> Result<(), ApiError> {
    post_json(url, body, timeout).map(|_| ())
}

/// 下发电源动作：POST /api/system/power。
/// 服务端延迟 1.5s 再执行 systemctl，保证 HTTP 响应能先回到面板，
/// 让确认层有时间切到「正在重启/关机…」。
pub(crate) fn post_power(action: &str) -> Result<(), ApiError> {
    post_unit(&format!("{BASE}/system/power"), &json!({ "action": action }), DEFAULT_TIMEOUT)
}

/// 下发蓝牙开关：POST /api/network/bluetooth。
/// 服务端优先 BlueZ，未接管 hci0 时自动退回 hciconfig + rfkill。
pub(crate) fn post_bluetooth(enabled: bool) -> Result<(), ApiError> {
    post_unit(
        &format!("{BASE}/network/bluetooth"),
        &json!({ "enabled": enabled }),
        Duration::from_secs(15),
    )
}

/// 下发 GPS 开关：POST /api/network/gps。
/// 服务端执行 `perseus-gps on|off`（lhd → glgps → gpsd 整套栈），启动约 2s，
/// 超时给到 25s；关闭时服务端顺带取消开机自启。
pub(crate) fn post_gps(enabled: bool) -> Result<(), ApiError> {
    post_unit(
        &format!("{BASE}/network/gps"),
        &json!({ "enabled": enabled }),
        Duration::from_secs(25),
    )
}

/// 下发热点开关：POST /api/network/hotspot。
/// 开 = 预检上游后 systemctl enable + start；关 = systemctl disable --now
/// （最多等待约 15s 清理 ap0 / nft / 策略路由），超时给到 25s。
pub(crate) fn post_hotspot(enabled: bool) -> Result<(), ApiError> {
    post_unit(
        &format!("{BASE}/network/hotspot"),
        &json!({ "enabled": enabled }),
        Duration::from_secs(25),
    )
}

/// 下发亮度：POST /api/hardware/brightness，服务端换算成背光节点的绝对值写入。
pub(crate) fn post_brightness(percent: u32) -> Result<(), ApiError> {
    let percent = percent.clamp(MIN_BRIGHTNESS, 100);
    post_unit(
        &format!("{BASE}/hardware/brightness"),
        &json!({ "percent": percent }),
        DEFAULT_TIMEOUT,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_envelope_returns_data() {
        let v = parse_envelope("http://test", r#"{"code":0,"data":{"x":1}}"#).expect("应解析成功");
        assert_eq!(v["x"], 1);
    }

    #[test]
    fn parse_envelope_extracts_error_message() {
        let err = parse_envelope("http://test", r#"{"code":-1,"error":"失败"}"#).expect_err("应返回错误");
        assert!(err.to_string().contains("失败"), "错误应包含服务端消息");
    }

    #[test]
    fn json_field_helpers_use_safe_defaults() {
        let v = json!({"n": 2.5, "i": 3, "s": "ok", "b": true});
        assert_eq!(jf(&v, "n"), 2.5);
        assert_eq!(ji(&v, "i"), 3);
        assert_eq!(js(&v, "s"), "ok");
        assert!(jb(&v, "b"));
        assert_eq!(jf(&v, "missing"), 0.0);
        assert!(!jb(&v, "missing"));
    }
}

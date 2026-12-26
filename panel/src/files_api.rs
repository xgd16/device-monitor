//! 文件管理 API 客户端与后端抽象。
//!
//! 面板不直接操作文件系统，全部通过本机 `/api/files/*` HTTP API；定义 [`FsBackend`]
//! 便于 macOS `--demo` 用内存文件树替换（见 `files_demo.rs`）。
//!
//! 约定：
//! - 所有路径参数做 UTF-8 百分号编码（路径常含中文/空格/`#`/`?`）；
//! - 错误统一转成可显示的中文字符串（沿用服务端 envelope 的 `error` 文案）；
//! - 长任务（压缩/解压/递归遍历）调用方给单独超时。

use std::io::Read;
use std::sync::OnceLock;
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};

use crate::api::{fetch_json, fetch_json_timeout, parse_envelope, post_json};

const API_TIMEOUT: Duration = Duration::from_secs(6);
const LONG_TIMEOUT: Duration = Duration::from_secs(300);
const RAW_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub size: u64,
    pub mode: String,
    pub owner: String,
    pub group: String,
    pub modified: i64,
}

#[derive(Debug, Clone)]
pub struct ListResult {
    pub path: String,
    pub entries: Vec<Entry>,
}

#[derive(Debug, Clone)]
pub struct ReadResult {
    pub offset: usize,
    pub total_size: usize,
    pub read_size: usize,
    pub truncated: bool,
    pub is_binary: bool,
    pub content: Option<String>,
    pub encoding: String,
}

#[derive(Debug, Clone, Default)]
pub struct DirSize {
    pub size: u64,
    pub files: u64,
    pub dirs: u64,
    pub errors: u64,
}

#[derive(Debug, Clone)]
pub struct SizeScanStatus {
    pub state: String,
    /// 后端按规范化路径返回的结果；单目录扫描时取第一个
    pub sizes: Vec<DirSize>,
    pub bytes: u64,
    pub files: u64,
    pub current: Option<String>,
    pub errors: Vec<String>,
}

pub trait FsBackend: Send + Sync {
    fn list(&self, path: &str) -> Result<ListResult, String>;
    fn stat(&self, path: &str) -> Result<Entry, String>;
    fn read(&self, path: &str, offset: usize, limit: usize) -> Result<ReadResult, String>;
    fn write(&self, path: &str, content: &str, create: bool, expected_size: Option<u64>) -> Result<(), String>;
    fn mkdir(&self, path: &str) -> Result<(), String>;
    fn rename(&self, from: &str, to: &str) -> Result<(), String>;
    fn move_file(&self, from: &str, to: &str) -> Result<(), String>;
    fn copy_file(&self, from: &str, to: &str) -> Result<(), String>;
    fn delete(&self, path: &str, recursive: bool) -> Result<(), String>;
    fn compress(&self, paths: &[String], output: &str, format: &str) -> Result<(), String>;
    fn extract(&self, path: &str, dest: &str, overwrite: bool) -> Result<(), String>;
    fn thumb(&self, path: &str, size: u32) -> Result<Vec<u8>, String>;
    /// 读取文件区间闭区间 `[start, end]`（单段 Range）。
    fn download_range(&self, path: &str, start: u64, end: u64) -> Result<Vec<u8>, String>;
    fn dirsize_start(&self, root: &str, path: &str) -> Result<String, String>;
    fn dirsize_status(&self, job: &str) -> Result<SizeScanStatus, String>;
    fn dirsize_cancel(&self, job: &str) -> Result<(), String>;
}

pub fn backend() -> &'static dyn FsBackend {
    static REAL: RealBackend = RealBackend;
    if crate::files::demo_mode() { crate::files_demo::backend() } else { &REAL }
}

/// UTF-8 百分号编码（unreserved 原样保留，其余 `%XX`）。
pub fn url_encode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 8);
    for b in raw.as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => out.push(*b as char),
            _ => {
                out.push('%');
                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0x0F) as usize] as char);
            }
        }
    }
    out
}

fn base() -> &'static str {
    crate::config::BASE
}

fn entry_from_json(v: &Value) -> Option<Entry> {
    let name = v.get("name")?.as_str()?.to_string();
    let path = v.get("path")?.as_str()?.to_string();
    Some(Entry {
        name,
        path,
        is_dir: v.get("is_dir").and_then(|x| x.as_bool()).unwrap_or(false),
        is_symlink: v.get("is_symlink").and_then(|x| x.as_bool()).unwrap_or(false),
        size: v.get("size").and_then(|x| x.as_u64()).unwrap_or(0),
        mode: v.get("mode").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        owner: v.get("owner").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        group: v.get("group").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        modified: v.get("modified").and_then(|x| x.as_i64()).unwrap_or(0),
    })
}

fn put_json<T: Serialize>(url: &str, body: &T, timeout: Duration) -> Result<Value, String> {
    let body = serde_json::to_string(body).map_err(|e| format!("请求编码失败：{e}"))?;
    let resp = ureq::put(url)
        .timeout(timeout)
        .set("Content-Type", "application/json")
        .send_string(&body)
        .map_err(|e| api_err(url, e))?;
    let text = resp.into_string().map_err(|e| format!("读取响应失败：{e}"))?;
    parse_envelope(url, &text).map_err(|e| e.to_string())
}

fn delete_json(url: &str) -> Result<Value, String> {
    let resp = ureq::delete(url).timeout(API_TIMEOUT).call().map_err(|e| api_err(url, e))?;
    let text = resp.into_string().map_err(|e| format!("读取响应失败：{e}"))?;
    parse_envelope(url, &text).map_err(|e| e.to_string())
}

fn api_err(url: &str, e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(code, resp) => {
            let body = resp.into_string().unwrap_or_default();
            if let Ok(v) = serde_json::from_str::<Value>(&body)
                && let Some(msg) = v.get("error").and_then(|x| x.as_str())
            {
                return format!("{}（HTTP {code}）", msg);
            }
            format!("请求失败（HTTP {code}）：{url}")
        }
        other => format!("连接失败：{other}"),
    }
}

fn raw_get(url: &str, range: Option<&str>, timeout: Duration, max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut req = ureq::get(url).timeout(timeout);
    if let Some(r) = range {
        req = req.set("Range", r);
    }
    let resp = match req.call() {
        Ok(r) => r,
        Err(ureq::Error::Status(code, resp)) => {
            let body = resp.into_string().unwrap_or_default();
            let msg = serde_json::from_str::<Value>(&body)
                .ok()
                .and_then(|v| v.get("error").and_then(|x| x.as_str()).map(str::to_string))
                .unwrap_or_else(|| format!("HTTP {code}"));
            return Err(msg);
        }
        Err(e) => return Err(format!("连接失败：{e}")),
    };
    let mut buf = Vec::new();
    let mut reader = resp.into_reader().take(max_bytes as u64 + 1);
    reader.read_to_end(&mut buf).map_err(|e| format!("读取数据失败：{e}"))?;
    if buf.len() > max_bytes {
        buf.truncate(max_bytes);
    }
    Ok(buf)
}

pub struct RealBackend;

impl FsBackend for RealBackend {
    fn list(&self, path: &str) -> Result<ListResult, String> {
        let url = format!("{}/files/list?path={}", base(), url_encode(path));
        let v = fetch_json_timeout(&url, API_TIMEOUT).map_err(|e| e.to_string())?;
        let mut entries = Vec::new();
        if let Some(arr) = v.get("entries").and_then(|x| x.as_array()) {
            for item in arr {
                if let Some(e) = entry_from_json(item) {
                    entries.push(e);
                }
            }
        }
        Ok(ListResult {
            path: v.get("path").and_then(|x| x.as_str()).unwrap_or(path).to_string(),
            entries,
        })
    }

    fn stat(&self, path: &str) -> Result<Entry, String> {
        let url = format!("{}/files/stat?path={}", base(), url_encode(path));
        let v = fetch_json(&url).map_err(|e| e.to_string())?;
        entry_from_json(&v).ok_or_else(|| "响应缺少文件信息".to_string())
    }

    fn read(&self, path: &str, offset: usize, limit: usize) -> Result<ReadResult, String> {
        let url = format!(
            "{}/files/read?path={}&offset={}&limit={}",
            base(),
            url_encode(path),
            offset,
            limit
        );
        let v = fetch_json_timeout(&url, Duration::from_secs(12)).map_err(|e| e.to_string())?;
        Ok(ReadResult {
            offset: v.get("offset").and_then(|x| x.as_u64()).unwrap_or(0) as usize,
            total_size: v.get("total_size").and_then(|x| x.as_u64()).unwrap_or(0) as usize,
            read_size: v.get("read_size").and_then(|x| x.as_u64()).unwrap_or(0) as usize,
            truncated: v.get("truncated").and_then(|x| x.as_bool()).unwrap_or(false),
            is_binary: v.get("is_binary").and_then(|x| x.as_bool()).unwrap_or(false),
            content: v.get("content").and_then(|x| x.as_str()).map(str::to_string),
            encoding: v.get("encoding").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        })
    }

    fn write(&self, path: &str, content: &str, create: bool, expected_size: Option<u64>) -> Result<(), String> {
        let url = format!("{}/files/write", base());
        let mut body = json!({ "path": path, "content": content, "create": create });
        if let Some(sz) = expected_size {
            body["expected_size"] = json!(sz);
        }
        put_json(&url, &body, Duration::from_secs(30)).map(|_| ())
    }

    fn mkdir(&self, path: &str) -> Result<(), String> {
        let url = format!("{}/files/mkdir", base());
        post_json(&url, &json!({ "path": path }), API_TIMEOUT).map(|_| ()).map_err(|e| e.to_string())
    }

    fn rename(&self, from: &str, to: &str) -> Result<(), String> {
        let url = format!("{}/files/rename", base());
        post_json(&url, &json!({ "from": from, "to": to }), API_TIMEOUT).map(|_| ()).map_err(|e| e.to_string())
    }

    fn move_file(&self, from: &str, to: &str) -> Result<(), String> {
        let url = format!("{}/files/move", base());
        post_json(&url, &json!({ "from": from, "to": to }), API_TIMEOUT).map(|_| ()).map_err(|e| e.to_string())
    }

    fn copy_file(&self, from: &str, to: &str) -> Result<(), String> {
        let url = format!("{}/files/copy", base());
        post_json(&url, &json!({ "from": from, "to": to }), API_TIMEOUT).map(|_| ()).map_err(|e| e.to_string())
    }

    fn delete(&self, path: &str, recursive: bool) -> Result<(), String> {
        let url = format!("{}/files/delete?path={}&recursive={recursive}", base(), url_encode(path));
        delete_json(&url).map(|_| ())
    }

    fn compress(&self, paths: &[String], output: &str, format: &str) -> Result<(), String> {
        let url = format!("{}/files/compress", base());
        post_json(
            &url,
            &json!({ "paths": paths, "output": output, "format": format }),
            LONG_TIMEOUT,
        )
        .map(|_| ())
        .map_err(|e| e.to_string())
    }

    fn extract(&self, path: &str, dest: &str, overwrite: bool) -> Result<(), String> {
        let url = format!("{}/files/extract", base());
        post_json(
            &url,
            &json!({ "path": path, "dest": dest, "overwrite": overwrite }),
            LONG_TIMEOUT,
        )
        .map(|_| ())
        .map_err(|e| e.to_string())
    }

    fn thumb(&self, path: &str, size: u32) -> Result<Vec<u8>, String> {
        let url = format!("{}/files/thumb?path={}&size={}", base(), url_encode(path), size.clamp(64, 1024));
        raw_get(&url, None, RAW_TIMEOUT, 8 * 1024 * 1024)
    }

    fn download_range(&self, path: &str, start: u64, end: u64) -> Result<Vec<u8>, String> {
        let url = format!("{}/files/download?path={}", base(), url_encode(path));
        let range = format!("bytes={start}-{end}");
        let want = end.saturating_sub(start) as usize + 1;
        raw_get(&url, Some(&range), RAW_TIMEOUT, want.max(1024))
    }

    fn dirsize_start(&self, root: &str, path: &str) -> Result<String, String> {
        let url = format!("{}/files/dirsize/scan", base());
        let v = post_json(&url, &json!({ "root": root, "paths": [path] }), API_TIMEOUT).map_err(|e| e.to_string())?;
        v.get("job").and_then(|x| x.as_str()).map(str::to_string).ok_or_else(|| "响应缺少任务号".to_string())
    }

    fn dirsize_status(&self, job: &str) -> Result<SizeScanStatus, String> {
        let url = format!("{}/files/dirsize/status?job={}", base(), url_encode(job));
        let v = fetch_json(&url).map_err(|e| e.to_string())?;
        let mut sizes = Vec::new();
        if let Some(obj) = v.get("sizes").and_then(|x| x.as_object()) {
            for item in obj.values() {
                sizes.push(DirSize {
                    size: item.get("size").and_then(|x| x.as_u64()).unwrap_or(0),
                    files: item.get("files").and_then(|x| x.as_u64()).unwrap_or(0),
                    dirs: item.get("dirs").and_then(|x| x.as_u64()).unwrap_or(0),
                    errors: item.get("errors").and_then(|x| x.as_u64()).unwrap_or(0),
                });
            }
        }
        let errors = v
            .get("errors")
            .and_then(|x| x.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        Ok(SizeScanStatus {
            state: v.get("state").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            sizes,
            bytes: v.get("bytes").and_then(|x| x.as_u64()).unwrap_or(0),
            files: v.get("files").and_then(|x| x.as_u64()).unwrap_or(0),
            current: v.get("current").and_then(|x| x.as_str()).map(str::to_string),
            errors,
        })
    }

    fn dirsize_cancel(&self, job: &str) -> Result<(), String> {
        let url = format!("{}/files/dirsize/cancel", base());
        post_json(&url, &json!({ "job": job }), API_TIMEOUT).map(|_| ()).map_err(|e| e.to_string())
    }
}

static RECENT_CACHE: OnceLock<std::sync::Mutex<Vec<String>>> = OnceLock::new();

fn recent_lock() -> &'static std::sync::Mutex<Vec<String>> {
    RECENT_CACHE.get_or_init(|| {
        let raw = device_monitor_settings::global().get("files.recent").unwrap_or_default();
        let list: Vec<String> = raw.lines().filter(|l| l.starts_with('/')).take(6).map(str::to_string).collect();
        std::sync::Mutex::new(list)
    })
}

/// 最近打开的目录（持久化最多 6 个）。
pub fn recent_paths() -> Vec<String> {
    recent_lock().lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn push_recent(path: &str) {
    let mut list = recent_lock().lock().unwrap_or_else(|e| e.into_inner());
    list.retain(|p| p != path);
    list.insert(0, path.to_string());
    list.truncate(6);
    let _ = device_monitor_settings::global().set("files.recent", &list.join("\n"));
}

pub fn init_recent() {
    let _ = recent_lock();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_encode_keeps_unreserved_and_encodes_utf8() {
        assert_eq!(url_encode("/sdcard/Download"), "%2Fsdcard%2FDownload");
        assert_eq!(url_encode("a b#c?d"), "a%20b%23c%3Fd");
        assert_eq!(url_encode("中文.txt"), "%E4%B8%AD%E6%96%87.txt");
    }
}

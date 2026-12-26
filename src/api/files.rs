//! 文件管理 API
//!
//! 提供目录浏览、读写、上传下载、创建/删除/移动/复制等操作。
//! 路径经 canonicalize 规范化，防止 `../` 穿越攻击。

use super::{error, success};
use axum::Json;
use axum::body::Body;
use axum::extract::{Multipart, Query};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt, SeekFrom};
use tokio::sync::Semaphore;
use tokio_util::io::ReaderStream;

const DEFAULT_READ_LIMIT: usize = 256 * 1024;
const MAX_READ_LIMIT: usize = 1024 * 1024;
/// 单次上传请求上限（整个 multipart body）
pub const MAX_UPLOAD_BYTES: usize = 4 * 1024 * 1024 * 1024;
/// 同时解码的缩略图数量：手机 CPU 弱，避免一屏图片同时解码把设备拖卡
static THUMB_SEMAPHORE: LazyLock<Semaphore> = LazyLock::new(|| Semaphore::new(3));
/// 一次"全扫"最多处理的顶层目录数，防止误扫超大目录时排半天队
const MAX_SCAN_PATHS: usize = 5000;

#[derive(Debug, Clone, Serialize)]
pub struct FileEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub mode: String,
    pub owner: String,
    pub group: String,
    pub modified: i64,
    pub is_symlink: bool,
}

#[derive(Deserialize)]
pub struct PathQuery {
    pub path: Option<String>,
    /// 为 true/1/yes 时使用 inline disposition 并设置合适 Content-Type，供浏览器内嵌预览
    pub inline: Option<String>,
}

#[derive(Deserialize)]
pub struct ReadQuery {
    pub path: String,
    pub offset: Option<usize>,
    pub limit: Option<usize>,
}

#[derive(Deserialize)]
pub struct ThumbQuery {
    pub path: String,
    /// 目标边长（像素），默认 240，限制在 64..=1024
    pub size: Option<u32>,
}

#[derive(Deserialize)]
pub struct DeleteQuery {
    pub path: String,
    pub recursive: Option<bool>,
}

#[derive(Deserialize)]
pub struct WriteBody {
    pub path: String,
    pub content: String,
    pub create: Option<bool>,
    /// 客户端读取时看到的文件大小；不一致说明文件已被改动，拒绝覆盖
    pub expected_size: Option<u64>,
}

#[derive(Deserialize)]
pub struct PathBody {
    pub path: String,
}

#[derive(Deserialize)]
pub struct FromToBody {
    pub from: String,
    pub to: String,
}

#[derive(Deserialize)]
pub struct CompressBody {
    pub paths: Vec<String>,
    pub output: String,
    pub format: String,
}

#[derive(Deserialize)]
pub struct ExtractBody {
    pub path: String,
    pub dest: String,
    pub overwrite: Option<bool>,
}

#[derive(Deserialize)]
pub struct SizeScanBody {
    /// 当前浏览目录，仅用于状态展示
    pub root: Option<String>,
    pub paths: Vec<String>,
}

#[derive(Deserialize)]
pub struct SizeScanQuery {
    pub job: String,
}

#[derive(Deserialize)]
pub struct SizeCancelBody {
    pub job: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DirSize {
    pub size: u64,
    pub files: u64,
    pub dirs: u64,
    pub errors: u64,
}

struct SizeScanState {
    state: &'static str,
    total: usize,
    scanned: usize,
    current: Option<String>,
    sizes: HashMap<String, DirSize>,
    errors: Vec<String>,
    started_at: i64,
    finished_at: Option<i64>,
}

struct SizeScanJob {
    id: String,
    root: String,
    state: Mutex<SizeScanState>,
    cancel: AtomicBool,
    live_bytes: AtomicU64,
    live_files: AtomicU64,
}

static SIZE_SCAN: LazyLock<Mutex<Option<Arc<SizeScanJob>>>> = LazyLock::new(|| Mutex::new(None));
static SIZE_SCAN_COUNTER: AtomicU64 = AtomicU64::new(1);

/// 规范化已存在路径。
fn resolve_path(raw: &str) -> Result<PathBuf, String> {
    validate_raw_path(raw)?;
    let joined = normalize_path(raw);
    fs::canonicalize(&joined).map_err(|e| format!("Path not found: {}", e))
}

/// 规范化待创建路径（目标可能尚不存在）。
fn resolve_path_for_create(raw: &str) -> Result<PathBuf, String> {
    validate_raw_path(raw)?;
    let joined = normalize_path(raw);
    if joined.exists() {
        return fs::canonicalize(&joined).map_err(|e| e.to_string());
    }
    let file_name = joined.file_name().ok_or_else(|| "Invalid path".to_string())?.to_owned();
    let parent = joined.parent().ok_or_else(|| "Invalid path".to_string())?;
    let parent_canon = if parent.as_os_str().is_empty() {
        PathBuf::from("/")
    } else {
        fs::canonicalize(parent).map_err(|e| format!("Parent path not found: {}", e))?
    };
    Ok(parent_canon.join(file_name))
}

fn validate_raw_path(raw: &str) -> Result<(), String> {
    if raw.is_empty() {
        return Err("Path is empty".into());
    }
    if raw.contains('\0') {
        return Err("Invalid path".into());
    }
    Ok(())
}

fn normalize_path(raw: &str) -> PathBuf {
    let path = if raw.starts_with('/') { PathBuf::from(raw) } else { PathBuf::from("/").join(raw) };
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::RootDir => out.push("/"),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("/");
                }
            }
            Component::Normal(p) => out.push(p),
            Component::Prefix(_) => out.push(comp.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        out.push("/");
    }
    out
}

fn mode_string(meta: &fs::Metadata) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let mode = meta.mode();
        format!(
            "{}{}{}{}{}{}{}{}{}",
            if mode & 0o400 != 0 { 'r' } else { '-' },
            if mode & 0o200 != 0 { 'w' } else { '-' },
            if mode & 0o100 != 0 { 'x' } else { '-' },
            if mode & 0o040 != 0 { 'r' } else { '-' },
            if mode & 0o020 != 0 { 'w' } else { '-' },
            if mode & 0o010 != 0 { 'x' } else { '-' },
            if mode & 0o004 != 0 { 'r' } else { '-' },
            if mode & 0o002 != 0 { 'w' } else { '-' },
            if mode & 0o001 != 0 { 'x' } else { '-' },
        )
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        "-".to_string()
    }
}

fn owner_group(_meta: &fs::Metadata) -> (String, String) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (format!("{}", _meta.uid()), format!("{}", _meta.gid()))
    }
    #[cfg(not(unix))]
    {
        ("-".into(), "-".into())
    }
}

fn entry_from_path(path: &Path) -> Result<FileEntry, String> {
    let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    let is_symlink = meta.file_type().is_symlink();
    let (is_dir, size, modified) = if is_symlink {
        let target_meta = fs::metadata(path).map_err(|e| e.to_string())?;
        (
            target_meta.is_dir(),
            target_meta.len(),
            target_meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0),
        )
    } else {
        (
            meta.is_dir(),
            meta.len(),
            meta.modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0),
        )
    };
    let (owner, group) = owner_group(&meta);
    Ok(FileEntry {
        name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string()),
        path: path.display().to_string(),
        is_dir,
        size,
        mode: mode_string(&meta),
        owner,
        group,
        modified,
        is_symlink,
    })
}

fn parent_path(path: &Path) -> Option<String> {
    path.parent().map(|p| {
        if p.as_os_str().is_empty() || p == Path::new("/") { "/".to_string() } else { p.display().to_string() }
    })
}

/// `GET /api/files/list?path=`
pub async fn list_files(Query(q): Query<PathQuery>) -> Json<Value> {
    let raw = q.path.as_deref().unwrap_or("/");
    let path = match resolve_path(raw) {
        Ok(p) => p,
        Err(e) => return error(&e),
    };
    if !path.is_dir() {
        return error("Not a directory");
    }

    tracing::info!(path = %path.display(), "files: list");

    let mut entries = Vec::new();
    let read_dir = match fs::read_dir(&path) {
        Ok(d) => d,
        Err(e) => return error(&format!("Failed to read directory: {}", e)),
    };

    for item in read_dir.flatten() {
        let entry_path = item.path();
        match entry_from_path(&entry_path) {
            Ok(entry) => entries.push(entry),
            Err(e) => tracing::warn!("Skip entry {}: {}", entry_path.display(), e),
        }
    }

    entries.sort_by(|a, b| match (a.is_dir, b.is_dir) {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
    });

    success(serde_json::json!({
        "path": path.display().to_string(),
        "parent": parent_path(&path),
        "entries": entries,
    }))
}

/// `GET /api/files/stat?path=`
pub async fn stat_file(Query(q): Query<PathQuery>) -> Json<Value> {
    let raw = match q.path.as_deref() {
        Some(p) => p,
        None => return error("path is required"),
    };
    let path = match resolve_path(raw) {
        Ok(p) => p,
        Err(e) => return error(&e),
    };
    match entry_from_path(&path) {
        Ok(entry) => success(entry),
        Err(e) => error(&e),
    }
}

/// `GET /api/files/read?path=&offset=&limit=`
pub async fn read_file(Query(q): Query<ReadQuery>) -> Json<Value> {
    let path = match resolve_path(&q.path) {
        Ok(p) => p,
        Err(e) => return error(&e),
    };
    if path.is_dir() {
        return error("Cannot read a directory");
    }

    let meta = match tokio::fs::metadata(&path).await {
        Ok(m) => m,
        Err(e) => return error(&format!("Failed to stat file: {}", e)),
    };
    let total = meta.len() as usize;
    let offset = q.offset.unwrap_or(0).min(total);
    let limit = q.limit.unwrap_or(DEFAULT_READ_LIMIT).clamp(1, MAX_READ_LIMIT);
    let want = limit.min(total - offset);

    let mut file = match tokio::fs::File::open(&path).await {
        Ok(f) => f,
        Err(e) => return error(&format!("Failed to open file: {}", e)),
    };
    if offset > 0 && file.seek(SeekFrom::Start(offset as u64)).await.is_err() {
        return error("Failed to seek file");
    }
    let mut buf = vec![0u8; want];
    if want > 0
        && let Err(e) = file.read_exact(&mut buf).await
    {
        return error(&format!("Failed to read file: {}", e));
    }

    // 严格 UTF-8 解码：不做 lossy 转换，避免把二进制/非 UTF-8 文件当文本编辑后写坏。
    // 切在 limit 边界上的半个多字节字符会被丢掉，下次从它的起始处重新读。
    let (content, is_binary, used, encoding) = decode_text(&buf);

    success(serde_json::json!({
        "path": path.display().to_string(),
        "offset": offset,
        "total_size": total,
        "read_size": used,
        "truncated": offset + used < total,
        "is_binary": is_binary,
        "content": content,
        "encoding": encoding,
    }))
}

/// 返回 `(文本, 是否二进制, 实际消费的字节数, 编码标记)`。
/// 含 NUL → 二进制；非法 UTF-8 但无 NUL → lossy 显示并标记 `utf-8-lossy`（禁止编辑）。
fn decode_text(bytes: &[u8]) -> (Option<String>, bool, usize, &'static str) {
    if bytes.contains(&0) {
        return (None, true, bytes.len(), "binary");
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => (Some(s.to_string()), false, bytes.len(), "utf-8"),
        Err(e) => {
            // error_len() == None 表示只是末尾字符不完整（被 limit 截断），丢掉即可
            if e.error_len().is_none() {
                let used = e.valid_up_to();
                let text = std::str::from_utf8(&bytes[..used]).unwrap_or("").to_string();
                (Some(text), false, used, "utf-8")
            } else {
                // 个别坏字节不该让整份日志不可读：lossy 展示，但前端禁止编辑
                (
                    Some(String::from_utf8_lossy(bytes).into_owned()),
                    false,
                    bytes.len(),
                    "utf-8-lossy",
                )
            }
        }
    }
}

/// `PUT /api/files/write`
pub async fn write_file(Json(body): Json<WriteBody>) -> Json<Value> {
    let path = match resolve_path_for_create(&body.path) {
        Ok(p) => p,
        Err(e) => return error(&e),
    };

    if path.exists() && path.is_dir() {
        return error("Path is a directory");
    }
    if !path.exists() && !body.create.unwrap_or(false) {
        return error("File does not exist; set create=true to create");
    }

    if let Some(expected) = body.expected_size {
        let actual = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        if actual != expected {
            return error("File changed on disk since it was opened; reload before saving");
        }
    }

    tracing::info!(path = %path.display(), "files: write");

    if let Some(parent) = path.parent()
        && !parent.exists()
        && let Err(e) = fs::create_dir_all(parent)
    {
        return error(&format!("Failed to create parent: {}", e));
    }

    // 先写临时文件再 rename，避免写到一半失败把原文件弄坏
    let tmp = match path.file_name() {
        Some(name) => path.with_file_name(format!(".{}.tmp-{}", name.to_string_lossy(), std::process::id())),
        None => return error("Invalid file path"),
    };
    if let Err(e) = fs::write(&tmp, &body.content) {
        let _ = fs::remove_file(&tmp);
        return error(&format!("Failed to write file: {}", e));
    }
    if let Err(e) = fs::rename(&tmp, &path) {
        let _ = fs::remove_file(&tmp);
        return error(&format!("Failed to save file: {}", e));
    }

    success(serde_json::json!({
        "path": path.display().to_string(),
        "size": body.content.len(),
    }))
}

/// `POST /api/files/upload`
pub async fn upload_file(mut multipart: Multipart) -> Json<Value> {
    let mut target_dir: Option<String> = None;
    let mut uploaded: Vec<serde_json::Value> = Vec::new();

    while let Ok(Some(field)) = multipart.next_field().await {
        let name = field.name().unwrap_or("").to_string();
        if name == "path" {
            if let Ok(text) = field.text().await {
                target_dir = Some(text);
            }
            continue;
        }
        if name == "file" {
            let dir_raw = match target_dir.as_deref() {
                Some(d) => d,
                None => return error("path field is required before file"),
            };
            let dir = match resolve_path(dir_raw) {
                Ok(p) => p,
                Err(e) => return error(&e),
            };
            if !dir.is_dir() {
                return error("Upload path is not a directory");
            }
            let raw_name = field.file_name().unwrap_or("upload").to_string();
            // 只取文件名部分，防止 multipart filename 里带 ../ 穿越
            let safe_name = match Path::new(&raw_name).file_name().and_then(|n| n.to_str()) {
                Some(n) if !n.is_empty() && n != "." && n != ".." => n.to_string(),
                _ => return error("Invalid upload file name"),
            };
            let dest = dir.join(&safe_name);
            let nonce =
                std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
            let tmp = dir.join(format!(".{safe_name}.part-{}-{nonce}", std::process::id()));

            let mut out = match tokio::fs::File::create(&tmp).await {
                Ok(f) => f,
                Err(e) => return error(&format!("Failed to create upload temp file: {}", e)),
            };
            let mut size: u64 = 0;
            let mut field = field;
            loop {
                match field.chunk().await {
                    Ok(Some(chunk)) => {
                        if let Err(e) = out.write_all(&chunk).await {
                            drop(out);
                            let _ = tokio::fs::remove_file(&tmp).await;
                            return error(&format!("Failed to write upload: {}", e));
                        }
                        size += chunk.len() as u64;
                    }
                    Ok(None) => break,
                    Err(e) => {
                        drop(out);
                        let _ = tokio::fs::remove_file(&tmp).await;
                        return error(&format!("Failed to read upload: {}", e));
                    }
                }
            }
            if let Err(e) = out.flush().await {
                drop(out);
                let _ = tokio::fs::remove_file(&tmp).await;
                return error(&format!("Failed to flush upload: {}", e));
            }
            drop(out);
            if let Err(e) = tokio::fs::rename(&tmp, &dest).await {
                let _ = tokio::fs::remove_file(&tmp).await;
                return error(&format!("Failed to save file: {}", e));
            }
            tracing::info!(path = %dest.display(), size, "files: upload");
            uploaded.push(serde_json::json!({
                "path": dest.display().to_string(),
                "size": size,
            }));
        }
    }

    if uploaded.is_empty() {
        return error("No file uploaded");
    }
    success(serde_json::json!({ "uploaded": uploaded }))
}

/// `GET /api/files/download?path=&inline=`
///
/// 支持单段 HTTP Range（视频/音频拖动进度、PDF 分页加载），文件按流发送，
/// 不再一次性 `fs::read` 进内存。
pub async fn download_file(Query(q): Query<PathQuery>, headers: HeaderMap) -> Response {
    let raw = match q.path.as_deref() {
        Some(p) => p,
        None => {
            return (StatusCode::BAD_REQUEST, error("path is required")).into_response();
        }
    };
    let path = match resolve_path(raw) {
        Ok(p) => p,
        Err(e) => {
            return (StatusCode::BAD_REQUEST, error(&e)).into_response();
        }
    };
    let meta = match tokio::fs::metadata(&path).await {
        Ok(m) => m,
        Err(e) => {
            return (StatusCode::NOT_FOUND, error(&format!("Failed to stat file: {}", e))).into_response();
        }
    };
    if meta.is_dir() {
        return (StatusCode::BAD_REQUEST, error("Cannot download a directory")).into_response();
    }
    let file_size = meta.len();

    let file_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "download".into());
    let inline = is_truthy(q.inline.as_deref());
    let content_type = if inline { mime_type_for_path(&path) } else { "application/octet-stream" };
    let disposition = content_disposition(inline, &file_name);
    let etag = format!("\"{:x}-{:x}\"", file_size, mtime_secs(&meta));

    if let Some(inm) = headers.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok())
        && inm.split(',').any(|t| t.trim() == etag)
    {
        return Response::builder()
            .status(StatusCode::NOT_MODIFIED)
            .header(header::ETAG, &etag)
            .header(header::CACHE_CONTROL, "private, max-age=0, must-revalidate")
            .body(Body::empty())
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    }

    let (status, start, end) = match parse_range(headers.get(header::RANGE), file_size) {
        RangeDecision::Partial(start, end) => (StatusCode::PARTIAL_CONTENT, start, end),
        RangeDecision::Unsatisfiable => {
            return Response::builder()
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{file_size}"))
                .header(header::ACCEPT_RANGES, "bytes")
                .body(Body::empty())
                .unwrap_or_else(|_| StatusCode::RANGE_NOT_SATISFIABLE.into_response());
        }
        RangeDecision::Full => (StatusCode::OK, 0, file_size.saturating_sub(1)),
    };
    let len = if file_size == 0 { 0 } else { end.saturating_sub(start) + 1 };

    let mut file = match tokio::fs::File::open(&path).await {
        Ok(f) => f,
        Err(e) => {
            return (StatusCode::INTERNAL_SERVER_ERROR, error(&format!("Failed to open file: {}", e))).into_response();
        }
    };
    if start > 0
        && let Err(e) = file.seek(SeekFrom::Start(start)).await
    {
        return (StatusCode::INTERNAL_SERVER_ERROR, error(&format!("Failed to seek file: {}", e))).into_response();
    }

    let mut builder = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CONTENT_DISPOSITION, disposition)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_LENGTH, len)
        .header(header::ETAG, etag)
        // 允许浏览器用 If-None-Match 复用，但每次都回源校验（文件可能被终端改掉）
        .header(header::CACHE_CONTROL, "private, max-age=0, must-revalidate");
    if status == StatusCode::PARTIAL_CONTENT {
        builder = builder.header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{file_size}"));
    }
    if content_type == "image/svg+xml" {
        builder = builder.header("content-security-policy", "default-src 'none'; style-src 'unsafe-inline'");
    }

    builder
        .body(Body::from_stream(ReaderStream::new(file.take(len))))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

enum RangeDecision {
    Full,
    Partial(u64, u64),
    Unsatisfiable,
}

fn parse_range(value: Option<&HeaderValue>, size: u64) -> RangeDecision {
    let Some(v) = value.and_then(|v| v.to_str().ok()) else {
        return RangeDecision::Full;
    };
    let Some(rest) = v.trim().strip_prefix("bytes=") else {
        return RangeDecision::Full;
    };
    // 多段 Range 不支持，退化为全量响应（浏览器仍能正常播放，只是不能 seek）
    if rest.contains(',') {
        return RangeDecision::Full;
    }
    let Some((start_s, end_s)) = rest.split_once('-') else {
        return RangeDecision::Full;
    };
    let start_s = start_s.trim();
    let end_s = end_s.trim();
    if size == 0 {
        return RangeDecision::Unsatisfiable;
    }
    let (start, end) = if start_s.is_empty() {
        let Ok(suffix) = end_s.parse::<u64>() else {
            return RangeDecision::Full;
        };
        if suffix == 0 {
            return RangeDecision::Unsatisfiable;
        }
        (size.saturating_sub(suffix), size - 1)
    } else {
        let Ok(start) = start_s.parse::<u64>() else {
            return RangeDecision::Full;
        };
        let end = if end_s.is_empty() {
            size - 1
        } else {
            match end_s.parse::<u64>() {
                Ok(e) => e.min(size - 1),
                Err(_) => return RangeDecision::Full,
            }
        };
        (start, end)
    };
    if start >= size || start > end { RangeDecision::Unsatisfiable } else { RangeDecision::Partial(start, end) }
}

fn is_truthy(value: Option<&str>) -> bool {
    match value {
        Some(v) => matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"),
        None => false,
    }
}

fn mtime_secs(meta: &fs::Metadata) -> u64 {
    meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0)
}

/// `Content-Disposition`，非 ASCII 文件名用 RFC 5987 的 `filename*`，避免中文名变乱码。
fn content_disposition(inline: bool, name: &str) -> String {
    let kind = if inline { "inline" } else { "attachment" };
    let ascii: String = name.chars().map(|c| if c.is_ascii_graphic() || c == ' ' { c } else { '_' }).collect();
    let ascii = ascii.replace('"', "_");
    let encoded: String = name
        .as_bytes()
        .iter()
        .map(|&b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    format!("{kind}; filename=\"{ascii}\"; filename*=UTF-8''{encoded}")
}

/// `GET /api/files/thumb?path=&size=&v=`
///
/// 图片缩略图，磁盘缓存，用于文件管理器网格视图。视频/HEIC/SVG 等返回 415，
/// 前端回退到图标或原图。
pub async fn thumb_file(Query(q): Query<ThumbQuery>) -> Response {
    let path = match resolve_path(&q.path) {
        Ok(p) => p,
        Err(e) => return (StatusCode::BAD_REQUEST, error(&e)).into_response(),
    };
    let meta = match tokio::fs::metadata(&path).await {
        Ok(m) => m,
        Err(e) => return (StatusCode::NOT_FOUND, error(&format!("Failed to stat file: {}", e))).into_response(),
    };
    if !meta.is_file() {
        return (StatusCode::BAD_REQUEST, error("Not a file")).into_response();
    }
    if !is_thumbable(&path) {
        return (
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            error("Thumbnail not supported for this type"),
        )
            .into_response();
    }

    let size = q.size.unwrap_or(240).clamp(64, 1024);
    let key = format!("{}|{}|{}|{}", path.display(), mtime_secs(&meta), meta.len(), size);
    let cache_dir = thumb_cache_dir();
    let cache_path = cache_dir.join(format!("{:016x}.jpg", fnv1a(key.as_bytes())));

    if let Ok(data) = tokio::fs::read(&cache_path).await {
        return thumbnail_response(data, "hit");
    }

    let src = path.clone();
    let dst = cache_path.clone();
    let _permit = THUMB_SEMAPHORE.acquire().await;
    let generated = tokio::task::spawn_blocking(move || generate_thumbnail(&src, size, &dst)).await;
    match generated {
        Ok(Ok(())) => match tokio::fs::read(&cache_path).await {
            Ok(data) => thumbnail_response(data, "miss"),
            Err(e) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                error(&format!("Failed to read thumbnail: {}", e)),
            )
                .into_response(),
        },
        Ok(Err(e)) => (StatusCode::UNPROCESSABLE_ENTITY, error(&e)).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            error(&format!("Thumbnail task failed: {}", e)),
        )
            .into_response(),
    }
}

fn thumbnail_response(data: Vec<u8>, cache: &str) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "image/jpeg")
        .header(header::CACHE_CONTROL, "public, max-age=604800, immutable")
        .header("x-thumb-cache", cache)
        .body(Body::from(data))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

fn thumb_cache_dir() -> std::path::PathBuf {
    static DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join("device-monitor-thumbs");
        let _ = fs::create_dir_all(&dir);
        dir
    })
    .clone()
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn is_thumbable(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()).map(|s| s.to_ascii_lowercase()).as_deref(),
        Some("jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" | "tif" | "tiff")
    )
}

fn generate_thumbnail(src: &Path, max: u32, dst: &Path) -> Result<(), String> {
    use image::ImageDecoder as _;
    let reader =
        image::ImageReader::open(src).map_err(|e| e.to_string())?.with_guessed_format().map_err(|e| e.to_string())?;
    let mut decoder = reader.into_decoder().map_err(|e| e.to_string())?;
    let orientation = decoder.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = image::DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    img.apply_orientation(orientation);
    let thumb = img.thumbnail(max, max);
    thumb.to_rgb8().save_with_format(dst, image::ImageFormat::Jpeg).map_err(|e| e.to_string())?;
    Ok(())
}

fn mime_type_for_path(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("png") => "image/png",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("bmp") => "image/bmp",
        Some("ico") => "image/x-icon",
        Some("avif") => "image/avif",
        Some("heic") => "image/heic",
        Some("heif") => "image/heif",
        Some("tif") | Some("tiff") => "image/tiff",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        Some("mov") => "video/quicktime",
        Some("mkv") => "video/x-matroska",
        Some("avi") => "video/x-msvideo",
        Some("m4v") => "video/x-m4v",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("ogg") | Some("oga") => "audio/ogg",
        Some("flac") => "audio/flac",
        Some("m4a") => "audio/mp4",
        Some("aac") => "audio/aac",
        Some("opus") => "audio/opus",
        Some("pdf") => "application/pdf",
        Some("txt") | Some("log") => "text/plain; charset=utf-8",
        Some("md") | Some("markdown") => "text/markdown; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("csv") => "text/csv; charset=utf-8",
        Some("tsv") => "text/tab-separated-values; charset=utf-8",
        Some("html") | Some("htm") => "text/html; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("js") | Some("mjs") => "text/javascript; charset=utf-8",
        Some("xml") => "application/xml; charset=utf-8",
        Some("wasm") => "application/wasm",
        _ => "application/octet-stream",
    }
}

/// `POST /api/files/mkdir`
pub async fn mkdir(Json(body): Json<PathBody>) -> Json<Value> {
    let path = match resolve_path_for_create(&body.path) {
        Ok(p) => p,
        Err(e) => return error(&e),
    };
    tracing::info!(path = %path.display(), "files: mkdir");
    match fs::create_dir_all(&path) {
        Ok(()) => success(serde_json::json!({ "path": path.display().to_string() })),
        Err(e) => error(&format!("Failed to create directory: {}", e)),
    }
}

/// `POST /api/files/rename`
pub async fn rename_file(Json(body): Json<FromToBody>) -> Json<Value> {
    let from = match resolve_path(&body.from) {
        Ok(p) => p,
        Err(e) => return error(&e),
    };
    let to = match resolve_path_for_create(&body.to) {
        Ok(p) => p,
        Err(e) => return error(&e),
    };
    tracing::info!(from = %from.display(), to = %to.display(), "files: rename");
    match fs::rename(&from, &to) {
        Ok(()) => success(serde_json::json!({
            "from": from.display().to_string(),
            "to": to.display().to_string(),
        })),
        Err(e) => error(&format!("Failed to rename: {}", e)),
    }
}

/// `POST /api/files/move`
pub async fn move_file(Json(body): Json<FromToBody>) -> Json<Value> {
    rename_file(Json(body)).await
}

/// `POST /api/files/copy`
pub async fn copy_file(Json(body): Json<FromToBody>) -> Json<Value> {
    let from = match resolve_path(&body.from) {
        Ok(p) => p,
        Err(e) => return error(&e),
    };
    let to = match resolve_path_for_create(&body.to) {
        Ok(p) => p,
        Err(e) => return error(&e),
    };
    if from.is_dir() {
        return error("Directory copy not supported; use move instead");
    }
    tracing::info!(from = %from.display(), to = %to.display(), "files: copy");
    match fs::copy(&from, &to) {
        Ok(size) => success(serde_json::json!({
            "from": from.display().to_string(),
            "to": to.display().to_string(),
            "size": size,
        })),
        Err(e) => error(&format!("Failed to copy: {}", e)),
    }
}

/// `DELETE /api/files/delete?path=&recursive=`
pub async fn delete_file(Query(q): Query<DeleteQuery>) -> Json<Value> {
    let path = match resolve_path(&q.path) {
        Ok(p) => p,
        Err(e) => return error(&e),
    };
    let recursive = q.recursive.unwrap_or(false);

    tracing::info!(path = %path.display(), recursive, "files: delete");

    let result = if path.is_dir() {
        if recursive { fs::remove_dir_all(&path) } else { fs::remove_dir(&path) }
    } else {
        fs::remove_file(&path)
    };

    match result {
        Ok(()) => success(serde_json::json!({ "path": path.display().to_string() })),
        Err(e) => error(&format!("Failed to delete: {}", e)),
    }
}

/// `POST /api/files/compress`
pub async fn compress_files(Json(body): Json<CompressBody>) -> Json<Value> {
    if body.paths.is_empty() {
        return error("paths is required");
    }

    let format = match super::archive::ArchiveFormat::parse(&body.format) {
        Ok(f) => f,
        Err(e) => return error(&e),
    };

    let mut resolved_paths: Vec<PathBuf> = Vec::new();
    for raw in &body.paths {
        match resolve_path(raw) {
            Ok(p) => resolved_paths.push(p),
            Err(e) => return error(&e),
        }
    }

    let output = match resolve_path_for_create(&body.output) {
        Ok(p) => p,
        Err(e) => return error(&e),
    };

    // 确保输出扩展名与格式一致
    let expected_ext = format.extension();
    if output.extension().and_then(|e| e.to_str()) != Some(expected_ext) {
        return error(&format!("Output file must have .{expected_ext} extension"));
    }

    match super::archive::compress(&resolved_paths, &output, format) {
        Ok(size) => success(serde_json::json!({
            "output": output.display().to_string(),
            "format": body.format,
            "size": size,
            "source_count": resolved_paths.len(),
        })),
        Err(e) => error(&e),
    }
}

/// `POST /api/files/extract`
pub async fn extract_files(Json(body): Json<ExtractBody>) -> Json<Value> {
    let archive = match resolve_path(&body.path) {
        Ok(p) => p,
        Err(e) => return error(&e),
    };

    let dest = match resolve_path_for_create(&body.dest) {
        Ok(p) => p,
        Err(e) => return error(&e),
    };

    let overwrite = body.overwrite.unwrap_or(false);

    match super::archive::extract(&archive, &dest, overwrite) {
        Ok(count) => success(serde_json::json!({
            "archive": archive.display().to_string(),
            "dest": dest.display().to_string(),
            "extracted_files": count,
        })),
        Err(e) => error(&e),
    }
}

// ── 文件夹大小扫描 ──────────────────────────────────────────────────────────
//
// 单次 HTTP 请求做递归扫描在大目录上会超时/看起来假死，所以这里用后台任务：
// POST /scan 启动，GET /status 轮询进度，POST /cancel 取消。一次只允许一个任务。

fn now_secs() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn is_pseudo_fs(path: &Path) -> bool {
    matches!(path.to_str(), Some("/proc" | "/sys" | "/dev"))
}

/// 递归统计目录大小；symlink/特殊文件跳过，权限错误计数后继续。可被 cancel 中断。
fn walk_dir_size(root: &Path, cancel: &AtomicBool, live_bytes: &AtomicU64, live_files: &AtomicU64) -> DirSize {
    let mut out = DirSize { size: 0, files: 0, dirs: 0, errors: 0 };
    let mut stack = vec![root.to_path_buf()];
    let mut visited: u64 = 0;

    while let Some(dir) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if is_pseudo_fs(&dir) {
            out.errors += 1;
            continue;
        }
        out.dirs += 1;
        let read_dir = match fs::read_dir(&dir) {
            Ok(d) => d,
            Err(_) => {
                out.errors += 1;
                continue;
            }
        };
        for item in read_dir {
            let entry = match item {
                Ok(e) => e,
                Err(_) => {
                    out.errors += 1;
                    continue;
                }
            };
            visited += 1;
            if visited.is_multiple_of(128) && cancel.load(Ordering::Relaxed) {
                return out;
            }
            let ft = match entry.file_type() {
                Ok(t) => t,
                Err(_) => {
                    out.errors += 1;
                    continue;
                }
            };
            if ft.is_dir() {
                stack.push(entry.path());
            } else if ft.is_file() {
                match entry.metadata() {
                    Ok(meta) => {
                        let len = meta.len();
                        out.size += len;
                        out.files += 1;
                        live_bytes.fetch_add(len, Ordering::Relaxed);
                        live_files.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(_) => out.errors += 1,
                }
            }
            // symlink / fifo / socket / device 不跟随也不计数
        }
    }
    out
}

async fn run_size_scan(job: Arc<SizeScanJob>, paths: Vec<PathBuf>) {
    for path in paths {
        if job.cancel.load(Ordering::Relaxed) {
            break;
        }
        {
            let mut st = job.state.lock().unwrap_or_else(|e| e.into_inner());
            st.current = Some(path.display().to_string());
        }

        let job2 = job.clone();
        let path2 = path.clone();
        let result = tokio::task::spawn_blocking(move || {
            walk_dir_size(&path2, &job2.cancel, &job2.live_bytes, &job2.live_files)
        })
        .await;

        let mut st = job.state.lock().unwrap_or_else(|e| e.into_inner());
        if job.cancel.load(Ordering::Relaxed) {
            break;
        }
        match result {
            Ok(ds) => {
                if ds.errors > 0 {
                    st.errors.push(format!("{}: {} 个条目无法读取", path.display(), ds.errors));
                }
                let key = path.display().to_string();
                st.sizes.insert(key, ds);
                st.scanned += 1;
            }
            Err(e) => st.errors.push(format!("{}: {}", path.display(), e)),
        }
    }

    let mut st = job.state.lock().unwrap_or_else(|e| e.into_inner());
    st.current = None;
    st.state = if st.scanned == st.total {
        "done"
    } else if job.cancel.load(Ordering::Relaxed) {
        "cancelled"
    } else {
        "error"
    };
    st.finished_at = Some(now_secs());
}

/// `POST /api/files/dirsize/scan` — 启动目录大小扫描
pub async fn start_size_scan(Json(body): Json<SizeScanBody>) -> Json<Value> {
    let root = body
        .root
        .as_deref()
        .and_then(|r| resolve_path(r).ok())
        .filter(|p| p.is_dir())
        .unwrap_or_else(|| PathBuf::from("/"));

    let mut seen = HashSet::new();
    let mut paths = Vec::new();
    for raw in body.paths.into_iter().take(MAX_SCAN_PATHS) {
        if let Ok(p) = resolve_path(&raw)
            && p.is_dir()
            && !is_pseudo_fs(&p)
            && seen.insert(p.clone())
        {
            paths.push(p);
        }
    }
    if paths.is_empty() {
        return error("没有可扫描的文件夹");
    }

    let mut guard = SIZE_SCAN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(job) = guard.as_ref() {
        let st = job.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.state == "running" {
            // 已有任务：返回同一个 job，前端切换到它的进度，不重复扫盘
            return success(serde_json::json!({
                "job": job.id,
                "root": job.root,
                "adopted": true,
            }));
        }
    }

    let id = format!("{}-{}", now_secs(), SIZE_SCAN_COUNTER.fetch_add(1, Ordering::Relaxed));
    let state = SizeScanState {
        state: "running",
        total: paths.len(),
        scanned: 0,
        current: None,
        sizes: HashMap::new(),
        errors: Vec::new(),
        started_at: now_secs(),
        finished_at: None,
    };
    let job = Arc::new(SizeScanJob {
        id: id.clone(),
        root: root.display().to_string(),
        state: Mutex::new(state),
        cancel: AtomicBool::new(false),
        live_bytes: AtomicU64::new(0),
        live_files: AtomicU64::new(0),
    });
    *guard = Some(job.clone());
    drop(guard);

    tokio::spawn(run_size_scan(job, paths));
    success(serde_json::json!({
        "job": id,
        "root": root.display().to_string(),
        "adopted": false,
    }))
}

/// `GET /api/files/dirsize/status?job=`
pub async fn size_scan_status(Query(q): Query<SizeScanQuery>) -> Json<Value> {
    let guard = SIZE_SCAN.lock().unwrap_or_else(|e| e.into_inner());
    let Some(job) = guard.as_ref() else {
        return success(serde_json::json!({ "state": "idle" }));
    };
    if job.id != q.job {
        return error("扫描任务不存在或已过期");
    }
    let st = job.state.lock().unwrap_or_else(|e| e.into_inner());
    success(serde_json::json!({
        "job": job.id,
        "root": job.root,
        "state": st.state,
        "total": st.total,
        "scanned": st.scanned,
        "bytes": job.live_bytes.load(Ordering::Relaxed),
        "files": job.live_files.load(Ordering::Relaxed),
        "current": st.current,
        "sizes": st.sizes,
        "errors": st.errors,
        "started_at": st.started_at,
        "finished_at": st.finished_at,
    }))
}

/// `POST /api/files/dirsize/cancel`
pub async fn cancel_size_scan(Json(body): Json<SizeCancelBody>) -> Json<Value> {
    let guard = SIZE_SCAN.lock().unwrap_or_else(|e| e.into_inner());
    let Some(job) = guard.as_ref() else {
        return error("没有正在运行的扫描");
    };
    if let Some(id) = body.job.as_deref()
        && id != job.id
    {
        return error("扫描任务不存在");
    }
    job.cancel.store(true, Ordering::Relaxed);
    success(serde_json::json!({ "job": job.id, "cancelled": true }))
}

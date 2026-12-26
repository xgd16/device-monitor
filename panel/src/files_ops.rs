//! 文件管理纯工具 + 递归操作（复制/移动/搜索）。
//!
//! 后端 `/files/copy` 只支持单文件、`/files/move` 是同分区 rename，因此目录复制与
//! 跨分区移动在这里用 API 组合完成；所有网络调用走 [`FsBackend`]，真实/演示共用。

use std::cmp::Ordering;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering as AtomicOrdering};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{FixedOffset, TimeZone};

use crate::files_api::{Entry, FsBackend};

pub const KIND_FOLDER: &str = "folder";
pub const KIND_TEXT: &str = "text";
pub const KIND_IMAGE: &str = "image";
pub const KIND_ARCHIVE: &str = "archive";
pub const KIND_AUDIO: &str = "audio";
pub const KIND_VIDEO: &str = "video";
pub const KIND_PDF: &str = "pdf";
pub const KIND_BINARY: &str = "binary";

const TEXT_EXT: &[&str] = &[
    "txt",
    "md",
    "markdown",
    "log",
    "json",
    "jsonc",
    "toml",
    "yaml",
    "yml",
    "ini",
    "conf",
    "cfg",
    "properties",
    "env",
    "sh",
    "bash",
    "zsh",
    "fish",
    "py",
    "rs",
    "go",
    "c",
    "h",
    "cc",
    "cpp",
    "cxx",
    "hpp",
    "hh",
    "js",
    "mjs",
    "cjs",
    "jsx",
    "ts",
    "tsx",
    "java",
    "kt",
    "kts",
    "lua",
    "rb",
    "php",
    "pl",
    "sql",
    "css",
    "scss",
    "less",
    "html",
    "htm",
    "xml",
    "svg",
    "csv",
    "tsv",
    "diff",
    "patch",
    "service",
    "desktop",
    "rules",
    "list",
    "sources",
    "cmake",
    "gradle",
    "srt",
    "ass",
    "vtt",
    "tex",
    "rst",
    "org",
    "gitignore",
    "dockerignore",
    "editorconfig",
    "lock",
];

const IMAGE_EXT: &[&str] = &["jpg", "jpeg", "png", "gif", "webp", "bmp", "tif", "tiff", "svg", "heic", "heif", "ico"];

const VIDEO_EXT: &[&str] = &["mp4", "mkv", "avi", "mov", "webm", "flv", "wmv", "m4v", "3gp", "ts", "mpg", "mpeg"];
const AUDIO_EXT: &[&str] = &["mp3", "flac", "wav", "ogg", "oga", "opus", "m4a", "aac", "wma", "amr", "mid", "midi"];
const ARCHIVE_EXT: &[&str] = &[
    "zip", "7z", "rar", "tar", "gz", "tgz", "bz2", "tbz2", "xz", "txz", "zst", "lz4", "iso", "img", "apk", "deb", "jar",
];

pub fn extension(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    match lower.rsplit_once('.') {
        Some((_, ext)) if !ext.is_empty() => ext.to_string(),
        _ => String::new(),
    }
}

pub fn classify(name: &str, is_dir: bool) -> &'static str {
    if is_dir {
        return KIND_FOLDER;
    }
    let lower = name.to_ascii_lowercase();
    let ext = extension(name);
    if IMAGE_EXT.contains(&ext.as_str()) {
        return KIND_IMAGE;
    }
    if ARCHIVE_EXT.contains(&ext.as_str()) {
        return KIND_ARCHIVE;
    }
    if VIDEO_EXT.contains(&ext.as_str()) {
        return KIND_VIDEO;
    }
    if AUDIO_EXT.contains(&ext.as_str()) {
        return KIND_AUDIO;
    }
    if ext == "pdf" {
        return KIND_PDF;
    }
    if TEXT_EXT.contains(&ext.as_str())
        || matches!(
            lower.as_str(),
            "readme" | "license" | "makefile" | "dockerfile" | "cargo.lock" | "hostname" | "os-release"
        )
        || lower.starts_with('.')
    {
        return KIND_TEXT;
    }
    KIND_BINARY
}

pub fn ext_tag(name: &str, is_dir: bool) -> String {
    if is_dir {
        return String::new();
    }
    let lower = name.to_ascii_lowercase();
    let ext = extension(name);
    if !ext.is_empty() {
        let mut tag = ext.to_ascii_uppercase();
        if tag.len() > 4 {
            tag.truncate(4);
        }
        return tag;
    }
    let kind = classify(name, false);
    match kind {
        KIND_TEXT => "TXT".into(),
        KIND_BINARY => "BIN".into(),
        KIND_IMAGE => "IMG".into(),
        KIND_AUDIO => "AUD".into(),
        KIND_VIDEO => "VID".into(),
        KIND_ARCHIVE => "ARC".into(),
        KIND_PDF => "PDF".into(),
        _ => {
            let mut tag: String = lower.chars().filter(|c| c.is_ascii_alphanumeric()).take(4).collect();
            tag.make_ascii_uppercase();
            if tag.is_empty() { "FILE".into() } else { tag }
        }
    }
}

/// 后端 `/files/extract` 支持的压缩格式（zip / 7z / rar）。
pub fn extractable_archive(name: &str) -> bool {
    matches!(extension(name).as_str(), "zip" | "7z" | "rar")
}

pub fn archive_stem(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".tar.gz") || lower.ends_with(".tar.bz2") || lower.ends_with(".tar.xz") {
        return name[..name.len() - 7].to_string();
    }
    match name.rsplit_once('.') {
        Some((base, _)) if !base.is_empty() => base.to_string(),
        _ => name.to_string(),
    }
}

pub fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    let b = bytes as f64;
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    if b < KB * KB {
        return fmt_unit(b / KB, 1, "KB");
    }
    if b < KB * KB * KB {
        return fmt_unit(b / KB / KB, 2, "MB");
    }
    if b < KB * KB * KB * KB {
        return fmt_unit(b / KB / KB / KB, 2, "GB");
    }
    fmt_unit(b / KB / KB / KB / KB, 2, "TB")
}

fn fmt_unit(v: f64, dec: usize, unit: &str) -> String {
    let mut s = format!("{v:.dec$}");
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    format!("{s} {unit}")
}

pub fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// 设备固定东八区（与时钟页一致），显示为「今天 HH:MM / MM-DD HH:MM / YYYY-MM-DD」。
pub fn format_time(ts: i64) -> String {
    if ts <= 0 {
        return "—".into();
    }
    let tz = FixedOffset::east_opt(8 * 3600).unwrap();
    let Some(dt) = tz.timestamp_opt(ts, 0).single() else { return "—".into() };
    let Some(now) = tz.timestamp_opt(now_secs(), 0).single() else { return "—".into() };
    if dt.date_naive() == now.date_naive() {
        format!("今天 {}", dt.format("%H:%M"))
    } else if dt.format("%Y").to_string() == now.format("%Y").to_string() {
        dt.format("%m-%d %H:%M").to_string()
    } else {
        dt.format("%Y-%m-%d").to_string()
    }
}

pub fn format_datetime_full(ts: i64) -> String {
    if ts <= 0 {
        return "—".into();
    }
    let tz = FixedOffset::east_opt(8 * 3600).unwrap();
    tz.timestamp_opt(ts, 0).single().map(|d| d.format("%Y-%m-%d %H:%M:%S").to_string()).unwrap_or_else(|| "—".into())
}

pub fn join_path(dir: &str, name: &str) -> String {
    if dir == "/" { format!("/{name}") } else { format!("{}/{}", dir.trim_end_matches('/'), name) }
}

pub fn parent_path(path: &str) -> String {
    if path == "/" || path.is_empty() {
        return "/".into();
    }
    match path.rfind('/') {
        Some(0) => "/".into(),
        Some(i) => path[..i].to_string(),
        None => "/".into(),
    }
}

pub fn base_name(path: &str) -> String {
    if path == "/" {
        return "根目录".into();
    }
    path.trim_end_matches('/').rsplit('/').next().unwrap_or(path).to_string()
}

/// 规范化路径（纯字符串，用于展示与安全检查）。
pub fn normalize_path(raw: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for seg in raw.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() { "/".into() } else { format!("/{}", parts.join("/")) }
}

/// 文件名合法性（单段名，不含 `/`）。
pub fn validate_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("名称不能为空".into());
    }
    if name == "." || name == ".." {
        return Err("不能使用 . 或 ..".into());
    }
    if name.contains('/') {
        return Err("名称不能包含 /".into());
    }
    if name.contains('\0') {
        return Err("名称包含非法字符".into());
    }
    if name.len() > 255 {
        return Err("名称过长（最多 255 字节）".into());
    }
    if name.trim().is_empty() {
        return Err("名称不能全是空格".into());
    }
    Ok(())
}

/// 生成不冲突的新名称：`name.txt` → `name (1).txt`。
pub fn auto_rename(name: &str, exists: impl Fn(&str) -> bool) -> String {
    if !exists(name) {
        return name.to_string();
    }
    let (base, ext) = match name.rsplit_once('.') {
        Some((b, e)) if !b.is_empty() && !e.is_empty() && e.len() <= 12 => (b.to_string(), format!(".{e}")),
        _ => (name.to_string(), String::new()),
    };
    for i in 1..=9999 {
        let candidate = format!("{base} ({i}){ext}");
        if !exists(&candidate) {
            return candidate;
        }
    }
    format!("{name}.copy")
}

/// 自然比较：数字按数值、忽略大小写；用于 `file2 < file10`。
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let al = a.to_lowercase();
    let bl = b.to_lowercase();
    let ac: Vec<char> = al.chars().collect();
    let bc: Vec<char> = bl.chars().collect();
    let (mut i, mut j) = (0usize, 0usize);
    while i < ac.len() && j < bc.len() {
        if ac[i].is_ascii_digit() && bc[j].is_ascii_digit() {
            let si = i;
            let sj = j;
            while i < ac.len() && ac[i].is_ascii_digit() {
                i += 1;
            }
            while j < bc.len() && bc[j].is_ascii_digit() {
                j += 1;
            }
            let an = ac[si..i].iter().collect::<String>().trim_start_matches('0').to_string();
            let bn = bc[sj..j].iter().collect::<String>().trim_start_matches('0').to_string();
            let ord = an.len().cmp(&bn.len()).then_with(|| an.cmp(&bn));
            if ord != Ordering::Equal {
                return ord;
            }
            // 数值相同：前导零少者在前
            let ord = (i - si).cmp(&(j - sj));
            if ord != Ordering::Equal {
                return ord;
            }
        } else {
            let ord = ac[i].cmp(&bc[j]);
            if ord != Ordering::Equal {
                return ord;
            }
            i += 1;
            j += 1;
        }
    }
    ac.len().cmp(&bc.len()).then_with(|| a.cmp(b))
}

/// 可见性过滤 + 排序（文件夹始终置顶）。
pub fn order_entries(mut entries: Vec<Entry>, key: &str, desc: bool, show_hidden: bool) -> Vec<Entry> {
    if !show_hidden {
        entries.retain(|e| !e.name.starts_with('.'));
    }
    entries.sort_by(|a, b| {
        let dir_ord = b.is_dir.cmp(&a.is_dir); // dirs first
        if dir_ord != Ordering::Equal {
            return dir_ord;
        }
        let ord = match key {
            "size" => a.size.cmp(&b.size),
            "time" => a.modified.cmp(&b.modified),
            "type" => extension(&a.name)
                .to_lowercase()
                .cmp(&extension(&b.name).to_lowercase())
                .then_with(|| natural_cmp(&a.name, &b.name)),
            _ => natural_cmp(&a.name, &b.name),
        };
        if desc { ord.reverse() } else { ord }
    });
    entries
}

pub fn count_dirs(entries: &[Entry]) -> usize {
    entries.iter().filter(|e| e.is_dir).count()
}

// ────────────────────────── 递归复制 / 移动 ──────────────────────────

#[derive(Clone, Default)]
pub struct OpProgress {
    pub files: u64,
    pub bytes: u64,
    pub current: String,
}

#[derive(Clone, Default, Debug)]
pub struct CopyStats {
    pub files: u64,
    pub bytes: u64,
    pub dirs: u64,
    pub skipped_links: u64,
    pub errors: u64,
}

const MAX_DEPTH: usize = 64;
const MAX_ENTRIES: u64 = 200_000;

/// 递归复制：源文件/目录 → 目标路径（目标为完整目标路径）。
/// `overwrite=true` 时合并已存在目录并覆盖文件；符号链接跳过并计数。
pub fn copy_tree(
    be: &dyn FsBackend,
    from: &str,
    to: &str,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&OpProgress),
) -> Result<CopyStats, String> {
    let mut stats = CopyStats::default();
    let prog = AtomicU64::new(0);
    let mut depth_guard = 0usize;
    copy_node(be, from, to, cancel, &mut stats, &prog, progress, &mut depth_guard)?;
    Ok(stats)
}

#[allow(clippy::too_many_arguments)]
fn copy_node(
    be: &dyn FsBackend,
    from: &str,
    to: &str,
    cancel: &AtomicBool,
    stats: &mut CopyStats,
    visited: &AtomicU64,
    progress: &mut dyn FnMut(&OpProgress),
    depth: &mut usize,
) -> Result<(), String> {
    if cancel.load(AtomicOrdering::Relaxed) {
        return Err("已取消".into());
    }
    if *depth > MAX_DEPTH {
        stats.errors += 1;
        return Ok(());
    }
    let entry = match be.stat(from) {
        Ok(e) => e,
        Err(e) => {
            stats.errors += 1;
            let _ = e;
            return Ok(());
        }
    };
    if entry.is_symlink {
        stats.skipped_links += 1;
        return Ok(());
    }
    if entry.is_dir {
        if let Err(e) = be.mkdir(to) {
            stats.errors += 1;
            tracing::warn!(target: "panel", "递归复制 mkdir 失败 {to}: {e}");
            return Ok(());
        }
        stats.dirs += 1;
        let list = match be.list(from) {
            Ok(l) => l,
            Err(e) => {
                stats.errors += 1;
                tracing::warn!(target: "panel", "递归复制列目录失败 {from}: {e}");
                return Ok(());
            }
        };
        *depth += 1;
        for child in list.entries {
            if cancel.load(AtomicOrdering::Relaxed) {
                *depth -= 1;
                return Err("已取消".into());
            }
            let seen = visited.fetch_add(1, AtomicOrdering::Relaxed);
            if seen > MAX_ENTRIES {
                stats.errors += 1;
                break;
            }
            let dst_child = join_path(to, &child.name);
            if child.is_symlink {
                stats.skipped_links += 1;
                continue;
            }
            if child.is_dir {
                if let Err(e) = copy_node(be, &child.path, &dst_child, cancel, stats, visited, progress, depth) {
                    *depth -= 1;
                    return Err(e);
                }
            } else {
                match be.copy_file(&child.path, &dst_child) {
                    Ok(()) => {
                        stats.files += 1;
                        stats.bytes += child.size;
                        let p = OpProgress { files: stats.files, bytes: stats.bytes, current: child.path.clone() };
                        progress(&p);
                    }
                    Err(e) => {
                        stats.errors += 1;
                        tracing::warn!(target: "panel", "复制文件失败 {}: {e}", child.path);
                    }
                }
            }
        }
        *depth -= 1;
        return Ok(());
    }
    // 普通文件
    match be.copy_file(from, to) {
        Ok(()) => {
            stats.files += 1;
            stats.bytes += entry.size;
            let p = OpProgress { files: stats.files, bytes: stats.bytes, current: from.to_string() };
            progress(&p);
        }
        Err(e) => {
            stats.errors += 1;
            tracing::warn!(target: "panel", "复制文件失败 {from}: {e}");
        }
    }
    Ok(())
}

fn cross_device_error(msg: &str) -> bool {
    let m = msg.to_lowercase();
    m.contains("cross-device")
        || m.contains("exdev")
        || m.contains("cross device")
        || m.contains("different filesystem")
        || m.contains("different file system")
}

/// 移动：优先 rename；跨设备失败时回退「递归复制 → 删源」，复制不完整绝不删源。
pub fn move_entry(
    be: &dyn FsBackend,
    from: &str,
    to: &str,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&OpProgress),
) -> Result<CopyStats, String> {
    match be.move_file(from, to) {
        Ok(()) => {
            let size = be.stat(to).map(|e| e.size).unwrap_or(0);
            let st = CopyStats { files: 1, bytes: size, dirs: 0, skipped_links: 0, errors: 0 };
            progress(&OpProgress { files: 1, bytes: size, current: from.to_string() });
            Ok(st)
        }
        Err(e) if cross_device_error(&e) => {
            let stats = copy_tree(be, from, to, cancel, progress)?;
            if stats.errors > 0 {
                return Err(format!("已复制但部分文件失败（{} 个错误），未删除源文件", stats.errors));
            }
            if cancel.load(AtomicOrdering::Relaxed) {
                return Err("已取消（源文件已保留）".into());
            }
            be.delete(from, true)?;
            Ok(stats)
        }
        Err(e) => Err(e),
    }
}

/// 目标路径是否位于源目录内部（含相同），防止把目录复制/移动到自身子目录。
pub fn is_inside(path: &str, root: &str) -> bool {
    let p = normalize_path(path);
    let r = normalize_path(root);
    if r == "/" {
        return p != "/";
    }
    p == r || p.starts_with(&format!("{r}/"))
}

// ────────────────────────── 递归搜索 ──────────────────────────

pub struct SearchOutcome {
    pub results: Vec<Entry>,
    pub truncated: bool,
}

/// 面板侧递归搜索（仅 current dir 下）：限深度、限结果、跳过伪文件系统与符号链接目录。
pub fn search_tree(
    be: &dyn FsBackend,
    root: &str,
    query: &str,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(usize, &str),
) -> SearchOutcome {
    let needle = query.to_lowercase();
    let mut results = Vec::new();
    let mut visited = 0usize;
    let mut truncated = false;
    let max_results = 300usize;
    let max_visited = 20_000usize;
    let max_depth = 12usize;
    let mut queue: VecDeque<(String, usize)> = VecDeque::new();
    queue.push_back((root.to_string(), 0));
    while let Some((dir, depth)) = queue.pop_front() {
        if cancel.load(AtomicOrdering::Relaxed) || results.len() >= max_results || visited >= max_visited {
            truncated = true;
            break;
        }
        progress(visited, &dir);
        let list = match be.list(&dir) {
            Ok(l) => l,
            Err(_) => continue,
        };
        for e in list.entries {
            visited += 1;
            if e.name.to_lowercase().contains(&needle) {
                results.push(e.clone());
                if results.len() >= max_results {
                    truncated = true;
                    break;
                }
            }
            if e.is_dir && !e.is_symlink && depth < max_depth {
                let skip = matches!(e.path.as_str(), "/proc" | "/sys" | "/dev" | "/run");
                if !skip {
                    queue.push_back((e.path.clone(), depth + 1));
                }
            }
        }
    }
    SearchOutcome { results, truncated }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_sort_orders_numbers() {
        assert_eq!(natural_cmp("file2", "file10"), Ordering::Less);
        assert_eq!(natural_cmp("A2", "a10"), Ordering::Less);
        assert_eq!(natural_cmp("abc", "abd"), Ordering::Less);
    }

    #[test]
    fn validation_rejects_bad_names() {
        assert!(validate_name("").is_err());
        assert!(validate_name(".").is_err());
        assert!(validate_name("..").is_err());
        assert!(validate_name("a/b").is_err());
        assert!(validate_name("   ").is_err());
        assert!(validate_name("正常名字.txt").is_ok());
        assert!(validate_name(&"a".repeat(256)).is_err());
    }

    #[test]
    fn auto_rename_keeps_extension() {
        let r = auto_rename("photo.jpg", |n| n == "photo.jpg" || n == "photo (1).jpg");
        assert_eq!(r, "photo (2).jpg");
        assert_eq!(auto_rename("folder", |n| n == "folder"), "folder (1)");
        assert_eq!(auto_rename("new.txt", |_| false), "new.txt");
    }

    #[test]
    fn format_size_and_paths() {
        assert_eq!(format_size(999), "999 B");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_size(1024 * 1024 + 512 * 1024), "1.5 MB");
        assert_eq!(format_size(3 * 1024 * 1024 / 2), "1.5 MB");
        assert_eq!(join_path("/", "a"), "/a");
        assert_eq!(join_path("/a/", "b"), "/a/b");
        assert_eq!(parent_path("/a/b"), "/a");
        assert_eq!(parent_path("/a"), "/");
        assert_eq!(base_name("/a/b/"), "b");
    }

    #[test]
    fn classify_common_files() {
        assert_eq!(classify("a.rs", false), KIND_TEXT);
        assert_eq!(classify("a.jpg", false), KIND_IMAGE);
        assert_eq!(classify("a.zip", false), KIND_ARCHIVE);
        assert_eq!(classify("a.bin", false), KIND_BINARY);
        assert_eq!(classify("dir", true), KIND_FOLDER);
        assert!(extractable_archive("a.zip"));
        assert!(extractable_archive("a.7z"));
        assert!(!extractable_archive("a.tar.gz"));
        assert_eq!(archive_stem("a.tar.gz"), "a");
        assert_eq!(archive_stem("a.zip"), "a");
    }

    #[test]
    fn order_puts_dirs_first_and_filters_hidden() {
        let mk = |name: &str, is_dir: bool, size: u64| Entry {
            name: name.into(),
            path: format!("/{name}"),
            is_dir,
            is_symlink: false,
            size,
            mode: String::new(),
            owner: String::new(),
            group: String::new(),
            modified: 0,
        };
        let entries = vec![
            mk("b.txt", false, 2),
            mk(".hidden", false, 1),
            mk("a", true, 0),
            mk("a10.txt", false, 10),
            mk("a2.txt", false, 2),
        ];
        let ordered = order_entries(entries.clone(), "name", false, false);
        let names: Vec<&str> = ordered.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["a", "a2.txt", "a10.txt", "b.txt"]);
        let ordered = order_entries(entries, "name", false, true);
        assert_eq!(ordered.len(), 5);
    }
}

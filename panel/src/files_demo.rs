//! `--demo` 内存文件树：macOS 预览与单测用，不访问本机 API。
//!
//! 实现与真实 `/api/files/*` 相同的 [`FsBackend`] 语义（包括 copy 不支持目录、
//! 文本二进制判定、expected_size 冲突检测等），方便验证文件管理 UI 全部分支。

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::files_api::{DirSize, Entry, FsBackend, ListResult, ReadResult, SizeScanStatus};

#[derive(Clone)]
enum Node {
    Dir { modified: i64 },
    File { data: Vec<u8>, modified: i64 },
}

struct DemoFs {
    nodes: BTreeMap<String, Node>,
}

static DEMO: OnceLock<DemoBackend> = OnceLock::new();

pub fn backend() -> &'static dyn FsBackend {
    DEMO.get_or_init(|| DemoBackend { fs: Mutex::new(build_fs()) })
}

struct DemoBackend {
    fs: Mutex<DemoFs>,
}

fn parent_of(path: &str) -> String {
    if path == "/" {
        return "/".into();
    }
    match path.rfind('/') {
        Some(0) => "/".into(),
        Some(i) => path[..i].to_string(),
        None => "/".into(),
    }
}

fn base_name(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_string()
}

fn norm(raw: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for seg in raw.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    if parts.is_empty() { "/".into() } else { format!("/{}", parts.join("/")) }
}

fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn demo_bmp(seed: u64, w: u32, h: u32) -> Vec<u8> {
    let row = (w * 3).div_ceil(4) * 4;
    let data_len = row * h;
    let mut out = Vec::with_capacity(54 + data_len as usize);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(54 + data_len).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(h as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend_from_slice(&2835u32.to_le_bytes());
    out.extend_from_slice(&2835u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    let p1 = (seed % 360) as f32;
    let p2 = ((seed / 7 + 120) % 360) as f32;
    for y in 0..h {
        let fy = y as f32 / h as f32;
        for x in 0..w {
            let fx = x as f32 / w as f32;
            let r = ((fx * 220.0) + 20.0) as u8;
            let g = ((fy * 220.0) + 20.0) as u8;
            let b = (((p1 / 360.0) * (1.0 - fx) + (p2 / 360.0) * fx) * 200.0 + 35.0) as u8;
            out.push(b);
            out.push(g);
            out.push(r);
        }
        out.resize(out.len() + (row - w * 3) as usize, 0);
    }
    out
}

fn log_sample() -> String {
    let mut s = String::new();
    for i in 0..420 {
        let lvl = match i % 17 {
            0 => "WARN",
            5 => "ERROR",
            _ => "INFO",
        };
        s.push_str(&format!(
            "2026-12-26 10:{:02}:{:02} {lvl} device-monitor: poll cycle #{i} cpu={:.1}% mem={:.1}% temp={:.1}C net_rx={}KB\n",
            (i * 7 / 60) % 60,
            (i * 13) % 60,
            18.0 + (i as f32 * 0.7).sin() * 14.0,
            55.0 + (i as f32 * 0.3).cos() * 8.0,
            37.0 + (i as f32 * 0.2).sin() * 6.0,
            120 + (i * 37) % 900,
        ));
    }
    s
}

fn build_fs() -> DemoFs {
    let mut nodes: BTreeMap<String, Node> = BTreeMap::new();
    let base_t = 1_795_000_000i64; // 2026-11 附近
    macro_rules! dir {
        ($p:expr, $t:expr $(,)?) => {
            nodes.insert(($p).to_string(), Node::Dir { modified: $t });
        };
    }
    macro_rules! file {
        ($p:expr, $data:expr, $t:expr $(,)?) => {
            nodes.insert(($p).to_string(), Node::File { data: $data, modified: $t });
        };
    }

    for p in [
        "/",
        "/sdcard",
        "/sdcard/Download",
        "/sdcard/Pictures",
        "/sdcard/Documents",
        "/sdcard/Music",
        "/root",
        "/root/.config",
        "/home",
        "/tmp",
        "/etc",
    ] {
        if !nodes.contains_key(p) {
            dir!(p, base_t + 3600);
        }
    }
    dir!("/sdcard/Pictures/旅行", base_t + 1200);

    file!(
        "/sdcard/notes.txt",
        "手机面板文件管理 Demo\n\n- 长按列表项进入多选\n- 右上「⋯」打开单条操作\n- 图片/文本/十六进制都可预览\n"
            .as_bytes()
            .to_vec(),
        base_t + 6000,
    );
    file!("/sdcard/Download/README.md", "# Device Monitor 文件管理\n\n> 台面仪表面板上的本机文件浏览器。\n\n## 支持\n\n- 浏览、复制/移动、压缩/解压\n- **文本编辑**与语法高亮预览\n- `图片`缩放与同目录切换\n- 十六进制查看二进制\n\n```rust\nfn main() {\n    println!(\"hello panel\");\n}\n```\n\n1. 新建文件夹\n2. 重命名\n3. 长按多选\n".as_bytes().to_vec(), base_t + 7200);
    file!(
        "/sdcard/Download/config.json",
        r#"{
  "hostname": "perseus",
  "panel": {
    "width": 540,
    "height": 1170,
    "theme": "dark",
    "vram_limit_mb": 256
  },
  "services": ["device-monitor", "mihomo", "xtokenhub"],
  "features": { "gpu": true, "touch": "libinput", "haptics": true }
}
"#
        .as_bytes()
        .to_vec(),
        base_t + 5000,
    );
    file!("/sdcard/Download/device-monitor.log", log_sample().into_bytes(), base_t + 8800);
    file!(
        "/sdcard/Download/data.csv",
        "时间,CPU%,内存%,温度,状态\n10:00,21.5,58.2,38.1,正常\n10:01,24.8,58.9,38.4,正常\n10:02,63.1,61.0,44.7,偏高\n"
            .as_bytes()
            .to_vec(),
        base_t + 4000,
    );
    file!(
        "/sdcard/Download/系统信息.txt",
        "系统：Ubuntu 26.04 LTS\n内核：7.1.0-rc1-sdm845-otg\n设备：Xiaomi Mi MIX 3\n面板：540×1170 @2x\n"
            .as_bytes()
            .to_vec(),
        base_t + 3000
    );
    file!(
        "/sdcard/Download/firmware.bin",
        (0..=255u8).cycle().take(4096).collect(),
        base_t + 2000
    );
    file!(
        "/sdcard/Download/archive-demo.zip",
        b"PK\x03\x04demo archive placeholder\n".to_vec(),
        base_t + 1500
    );
    file!("/sdcard/Pictures/sunset.jpg", demo_bmp(23, 64, 48), base_t + 900);
    file!("/sdcard/Pictures/IMG_0002.jpg", demo_bmp(95, 64, 48), base_t + 800);
    file!("/sdcard/Pictures/IMG_0003.jpg", demo_bmp(200, 64, 48), base_t + 700);
    file!("/sdcard/Pictures/旅行/全景.jpg", demo_bmp(310, 64, 48), base_t + 600);
    file!(
        "/sdcard/Documents/main.rs",
        "use std::path::Path;\n\n/// 文件管理示例\nfn main() {\n    let root = Path::new(\"/sdcard\");\n    for entry in std::fs::read_dir(root).unwrap() {\n        let entry = entry.unwrap();\n        println!(\"{} {:?}\", entry.file_name().to_string_lossy(), entry.path());\n    }\n    let count = (1..=10).filter(|n| n % 2 == 0).count();\n    println!(\"even = {count}\");\n}\n".as_bytes().to_vec(),
        base_t + 4600,
    );
    file!(
        "/sdcard/Documents/script.py",
        "#!/usr/bin/env python3\nimport os\nimport time\n\n\ndef scan(root: str) -> int:\n    \"\"\"统计文件数量\"\"\"\n    total = 0\n    for dirpath, dirs, files in os.walk(root):\n        total += len(files)\n        print(f\"{dirpath}: {len(files)} files\")\n    return total\n\n\nif __name__ == \"__main__\":\n    t0 = time.time()\n    print(\"total\", scan(\"/sdcard\"))\n    print(f\"elapsed {time.time() - t0:.2f}s\")\n".as_bytes().to_vec(),
        base_t + 4500,
    );
    file!(
        "/sdcard/Documents/config.toml",
        "[panel]\n# 面板配置\ntheme = \"dark\"\nwidth = 540\nheight = 1170\n\n[server]\nbind = \"0.0.0.0:3000\"\nrefresh_secs = 5\n\n[features]\nhaptics = true\nkeyboard = \"custom\"\n".as_bytes().to_vec(),
        base_t + 4400,
    );
    file!(
        "/sdcard/Documents/清理日志.sh",
        "#!/bin/sh\n# 清理 7 天前日志\nLOG_DIR=/var/log/device-monitor\nfind \"$LOG_DIR\" -name '*.log' -mtime +7 -delete\necho \"done: $LOG_DIR\"\n".as_bytes().to_vec(),
        base_t + 4300,
    );
    file!(
        "/sdcard/Documents/笔记.md",
        "# 待办\n\n- [x] 文件管理列表\n- [ ] 压缩与解压\n- [ ] 图片预览缩放\n\n> 系统终端与面板共用 settings 表\n"
            .as_bytes()
            .to_vec(),
        base_t + 4200,
    );
    file!(
        "/root/.bashrc",
        "export PS1='\\u@\\h:\\w\\$ '\nalias ll='ls -alF'\n".as_bytes().to_vec(),
        base_t + 1000
    );
    file!(
        "/root/project-notes.txt",
        "面板布局：540x1170\n固定竖屏，触控目标 >= 52px\n".as_bytes().to_vec(),
        base_t + 1000
    );
    file!("/etc/hostname", "perseus\n".as_bytes().to_vec(), base_t);
    file!(
        "/etc/os-release",
        "PRETTY_NAME=\"Ubuntu 26.04 LTS\"\nNAME=\"Ubuntu\"\nVERSION_ID=\"26.04\"\nARCH=\"aarch64\"\n"
            .as_bytes()
            .to_vec(),
        base_t
    );
    file!(
        "/tmp/panel-preview.txt",
        "临时文件示例\n可以直接删除或移动。\n".as_bytes().to_vec(),
        base_t + 100
    );
    // 重命名项目录
    dir!("/sdcard/Documents/旧目录", base_t);
    file!("/sdcard/Documents/旧目录/a.txt", b"alpha\n".to_vec(), base_t);
    file!("/sdcard/Documents/旧目录/b.txt", b"beta\n".to_vec(), base_t);

    DemoFs { nodes }
}

fn entry_of(path: &str, node: &Node) -> Entry {
    let name = if path == "/" { "/".into() } else { base_name(path) };
    match node {
        Node::Dir { modified } => Entry {
            name,
            path: path.to_string(),
            is_dir: true,
            is_symlink: false,
            size: 0,
            mode: "rwxr-xr-x".into(),
            owner: "0".into(),
            group: "0".into(),
            modified: *modified,
        },
        Node::File { data, modified } => Entry {
            name,
            path: path.to_string(),
            is_dir: false,
            is_symlink: false,
            size: data.len() as u64,
            mode: "rw-r--r--".into(),
            owner: "0".into(),
            group: "0".into(),
            modified: *modified,
        },
    }
}

impl DemoFs {
    fn get(&self, path: &str) -> Result<(&String, &Node), String> {
        let norm = norm(path);
        self.nodes.get_key_value(&norm).ok_or_else(|| format!("Path not found: {norm}"))
    }

    fn stat(&self, path: &str) -> Result<Entry, String> {
        let (p, n) = self.get(path)?;
        Ok(entry_of(p, n))
    }

    fn list(&self, path: &str) -> Result<ListResult, String> {
        let p = norm(path);
        match self.nodes.get(&p) {
            Some(Node::Dir { .. }) => {}
            Some(_) => return Err("Not a directory".into()),
            None => return Err(format!("Path not found: {p}")),
        }
        let mut entries = Vec::new();
        for (k, v) in &self.nodes {
            if k == "/" {
                continue;
            }
            if parent_of(k) == p {
                entries.push(entry_of(k, v));
            }
        }
        Ok(ListResult { path: p, entries })
    }
}

impl FsBackend for DemoBackend {
    fn list(&self, path: &str) -> Result<ListResult, String> {
        self.fs.lock().unwrap_or_else(|e| e.into_inner()).list(path)
    }

    fn stat(&self, path: &str) -> Result<Entry, String> {
        self.fs.lock().unwrap_or_else(|e| e.into_inner()).stat(path)
    }

    fn read(&self, path: &str, offset: usize, limit: usize) -> Result<ReadResult, String> {
        let fs = self.fs.lock().unwrap_or_else(|e| e.into_inner());
        let (_, n) = fs.get(path)?;
        let Node::File { data, .. } = n else { return Err("Cannot read a directory".into()) };
        let total = data.len();
        let offset = offset.min(total);
        let want = limit.clamp(1, 1024 * 1024).min(total - offset);
        let slice = &data[offset..offset + want];
        let (content, is_binary, used, encoding) = decode_text(slice);
        Ok(ReadResult {
            offset,
            total_size: total,
            read_size: used,
            truncated: offset + used < total,
            is_binary,
            content,
            encoding: encoding.into(),
        })
    }

    fn write(&self, path: &str, content: &str, create: bool, expected_size: Option<u64>) -> Result<(), String> {
        let mut fs = self.fs.lock().unwrap_or_else(|e| e.into_inner());
        let p = norm(path);
        if p == "/" {
            return Err("Invalid path".into());
        }
        if fs.nodes.contains_key(&p) && matches!(fs.nodes.get(&p), Some(Node::Dir { .. })) {
            return Err("Path is a directory".into());
        }
        let exists = fs.nodes.contains_key(&p);
        if !exists && !create {
            return Err("File does not exist; set create=true to create".into());
        }
        if let Some(exp) = expected_size {
            let actual = match fs.nodes.get(&p) {
                Some(Node::File { data, .. }) => data.len() as u64,
                _ => 0,
            };
            if actual != exp {
                return Err("File changed on disk since it was opened; reload before saving".into());
            }
        }
        let parent = parent_of(&p);
        if !fs.nodes.contains_key(&parent) {
            return Err(format!("Parent path not found: {parent}"));
        }
        fs.nodes.insert(p, Node::File { data: content.as_bytes().to_vec(), modified: now_secs() });
        Ok(())
    }

    fn mkdir(&self, path: &str) -> Result<(), String> {
        let mut fs = self.fs.lock().unwrap_or_else(|e| e.into_inner());
        let p = norm(path);
        if p == "/" {
            return Ok(());
        }
        if matches!(fs.nodes.get(&p), Some(Node::File { .. })) {
            return Err("File exists at path".into());
        }
        // create_dir_all：补齐父级
        let mut cur = String::new();
        for seg in p.trim_start_matches('/').split('/') {
            cur.push('/');
            cur.push_str(seg);
            fs.nodes.entry(cur.clone()).or_insert(Node::Dir { modified: now_secs() });
        }
        Ok(())
    }

    fn rename(&self, from: &str, to: &str) -> Result<(), String> {
        let mut fs = self.fs.lock().unwrap_or_else(|e| e.into_inner());
        let f = norm(from);
        let t = norm(to);
        if f == "/" || t == "/" || f == t {
            return Err("Invalid rename target".into());
        }
        let Some(node) = fs.nodes.remove(&f) else { return Err(format!("Path not found: {f}")) };
        let parent = parent_of(&t);
        if !fs.nodes.contains_key(&parent) {
            fs.nodes.insert(f, node);
            return Err(format!("Parent path not found: {parent}"));
        }
        // 目录重命名同时搬移子树
        let prefix = format!("{f}/");
        let children: Vec<(String, Node)> =
            fs.nodes.iter().filter(|(k, _)| k.starts_with(&prefix)).map(|(k, v)| (k.clone(), v.clone())).collect();
        for (k, _) in &children {
            fs.nodes.remove(k);
        }
        let replace_existing = fs.nodes.get(&t).map(|n| matches!(n, Node::File { .. })).unwrap_or(false);
        if replace_existing {
            fs.nodes.remove(&t);
        }
        fs.nodes.insert(t.clone(), node);
        for (k, v) in children {
            let rest = k.strip_prefix(&f).unwrap_or(&k);
            fs.nodes.insert(format!("{t}{rest}"), v);
        }
        Ok(())
    }

    fn move_file(&self, from: &str, to: &str) -> Result<(), String> {
        // Demo 统一视为同分区 rename
        self.rename(from, to)
    }

    fn copy_file(&self, from: &str, to: &str) -> Result<(), String> {
        let mut fs = self.fs.lock().unwrap_or_else(|e| e.into_inner());
        let f = norm(from);
        let t = norm(to);
        match fs.nodes.get(&f).cloned() {
            Some(Node::File { data, .. }) => {
                let parent = parent_of(&t);
                if !fs.nodes.contains_key(&parent) {
                    return Err(format!("Parent path not found: {parent}"));
                }
                fs.nodes.insert(t, Node::File { data, modified: now_secs() });
                Ok(())
            }
            Some(Node::Dir { .. }) => Err("Directory copy not supported; use move instead".into()),
            None => Err(format!("Path not found: {f}")),
        }
    }

    fn delete(&self, path: &str, recursive: bool) -> Result<(), String> {
        let mut fs = self.fs.lock().unwrap_or_else(|e| e.into_inner());
        let p = norm(path);
        if p == "/" {
            return Err("Refuse to delete root".into());
        }
        match fs.nodes.get(&p) {
            None => Err(format!("Path not found: {p}")),
            Some(Node::Dir { .. }) => {
                let has_children = fs.nodes.keys().any(|k| k != &p && parent_of(k) == p);
                if has_children && !recursive {
                    return Err("Directory not empty".into());
                }
                fs.nodes.retain(|k, _| k != &p && !k.starts_with(&format!("{p}/")));
                Ok(())
            }
            Some(Node::File { .. }) => {
                fs.nodes.remove(&p);
                Ok(())
            }
        }
    }

    fn compress(&self, paths: &[String], output: &str, format: &str) -> Result<(), String> {
        let mut fs = self.fs.lock().unwrap_or_else(|e| e.into_inner());
        let ext = format.to_lowercase();
        if !output.to_lowercase().ends_with(&format!(".{ext}")) {
            return Err(format!("Output file must have .{ext} extension"));
        }
        for p in paths {
            let n = norm(p);
            if !fs.nodes.contains_key(&n) {
                return Err(format!("Path not found: {n}"));
            }
        }
        let out = norm(output);
        if let Some(parent) = Some(parent_of(&out))
            && !fs.nodes.contains_key(&parent)
        {
            return Err(format!("Parent path not found: {parent}"));
        }
        let mut data = Vec::new();
        data.extend_from_slice(&[0x50, 0x4b, 0x03, 0x04]);
        data.extend_from_slice(b"DEMO ARCHIVE ");
        for p in paths {
            data.extend_from_slice(p.as_bytes());
            data.push(b'\n');
        }
        fs.nodes.insert(out, Node::File { data, modified: now_secs() });
        Ok(())
    }

    fn extract(&self, path: &str, dest: &str, overwrite: bool) -> Result<(), String> {
        let mut fs = self.fs.lock().unwrap_or_else(|e| e.into_inner());
        let p = norm(path);
        let Some(Node::File { .. }) = fs.nodes.get(&p) else { return Err(format!("Path not found: {p}")) };
        let d = norm(dest);
        if fs.nodes.contains_key(&d) && !overwrite && matches!(fs.nodes.get(&d), Some(Node::File { .. })) {
            return Err("Target exists; enable overwrite".into());
        }
        // 补齐目标目录
        let mut cur = String::new();
        for seg in d.trim_start_matches('/').split('/') {
            cur.push('/');
            cur.push_str(seg);
            fs.nodes.entry(cur.clone()).or_insert(Node::Dir { modified: now_secs() });
        }
        let sample = format!("从 {} 解压的演示文件\n", base_name(&p));
        fs.nodes.insert(
            format!("{d}/README.txt"),
            Node::File { data: sample.into_bytes(), modified: now_secs() },
        );
        Ok(())
    }

    fn thumb(&self, path: &str, _size: u32) -> Result<Vec<u8>, String> {
        let fs = self.fs.lock().unwrap_or_else(|e| e.into_inner());
        let (p, n) = fs.get(path)?;
        let Node::File { data, .. } = n else { return Err("Not a file".into()) };
        let lower = p.to_lowercase();
        if !(lower.ends_with(".jpg") || lower.ends_with(".jpeg") || lower.ends_with(".png") || lower.ends_with(".bmp"))
        {
            return Err("Thumbnail not supported for this type".into());
        }
        if data.starts_with(b"BM") {
            return Ok(data.clone());
        }
        let seed = p.bytes().fold(7u64, |a, b| a.wrapping_mul(31).wrapping_add(b as u64));
        Ok(demo_bmp(seed, 64, 48))
    }

    fn download_range(&self, path: &str, start: u64, end: u64) -> Result<Vec<u8>, String> {
        let fs = self.fs.lock().unwrap_or_else(|e| e.into_inner());
        let (_, n) = fs.get(path)?;
        let Node::File { data, .. } = n else { return Err("Cannot download a directory".into()) };
        if data.is_empty() {
            return Ok(Vec::new());
        }
        let start = start.min(data.len() as u64 - 1) as usize;
        let end = end.min(data.len() as u64 - 1) as usize;
        if start > end {
            return Ok(Vec::new());
        }
        Ok(data[start..=end].to_vec())
    }

    fn dirsize_start(&self, _root: &str, path: &str) -> Result<String, String> {
        let fs = self.fs.lock().unwrap_or_else(|e| e.into_inner());
        fs.get(path)?;
        Ok("demo-scan".into())
    }

    fn dirsize_status(&self, _job: &str) -> Result<SizeScanStatus, String> {
        let fs = self.fs.lock().unwrap_or_else(|e| e.into_inner());
        let mut size = 0u64;
        let mut files = 0u64;
        let mut dirs = 0u64;
        for node in fs.nodes.values() {
            match node {
                Node::Dir { .. } => dirs += 1,
                Node::File { data, .. } => {
                    size += data.len() as u64;
                    files += 1;
                }
            }
        }
        Ok(SizeScanStatus {
            state: "done".into(),
            sizes: vec![DirSize { size, files, dirs, errors: 0 }],
            bytes: size,
            files,
            current: None,
            errors: Vec::new(),
        })
    }

    fn dirsize_cancel(&self, _job: &str) -> Result<(), String> {
        Ok(())
    }
}

fn decode_text(bytes: &[u8]) -> (Option<String>, bool, usize, &'static str) {
    if bytes.contains(&0) {
        return (None, true, bytes.len(), "binary");
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => (Some(s.to_string()), false, bytes.len(), "utf-8"),
        Err(e) => {
            if e.error_len().is_none() {
                let used = e.valid_up_to();
                (Some(String::from_utf8_lossy(&bytes[..used]).into_owned()), false, used, "utf-8")
            } else {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_tree_has_expected_dirs() {
        let b = backend();
        let r = b.list("/sdcard").unwrap();
        assert!(r.entries.iter().any(|e| e.name == "Download" && e.is_dir));
        assert!(r.entries.iter().any(|e| e.name == "Pictures" && e.is_dir));
    }

    #[test]
    fn demo_write_checks_expected_size_and_reads_back() {
        let b = backend();
        let p = "/tmp/unit-test.txt";
        b.write(p, "hello", true, None).unwrap();
        let r = b.read(p, 0, 1024).unwrap();
        assert_eq!(r.content.as_deref(), Some("hello"));
        assert!(b.write(p, "changed", false, Some(3)).is_err());
        b.write(p, "world", false, Some(5)).unwrap();
        b.delete(p, false).unwrap();
    }

    #[test]
    fn demo_copy_rejects_directories() {
        let b = backend();
        assert!(b.copy_file("/sdcard/Documents", "/tmp/docs").is_err());
        b.copy_file("/sdcard/notes.txt", "/tmp/notes.txt").unwrap();
        b.delete("/tmp/notes.txt", false).unwrap();
    }
}

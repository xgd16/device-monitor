//! 物理音量键（音量上 / 音量下）监听与窄幅台面仪表音量浮窗。
//!
//! - 通过 `/sys/class/input/eventN/device/capabilities/key` 的 KEY 位图自动发现
//!   支持 KEY_VOLUMEUP / KEY_VOLUMEDOWN 的输入设备，不硬编码 event 编号；
//!   跳过耳机孔/手柄等会把线控按键映射成音量键的伪设备（旧 hotkeys 同样跳过）。
//! - 每次按下（含长按连发）经 `wpctl` 调整默认输出 sink 的音量，步进 5%；
//!   音量上会取消静音。
//! - 屏幕亮着时在面板左上角短暂显示窄幅竖向量表（约 1.6 秒后淡出）；熄屏时只调音量、
//!   不触发任何 UI 更新，避免把 OLED 屏/渲染循环叫醒。

use slint::ComponentHandle;

use crate::{App, Ui};

/// 单次按键的音量步进（百分比）。
#[cfg(any(target_os = "linux", test))]
const STEP_PERCENT: u32 = 5;
#[cfg(any(target_os = "linux", test))]
const KEY_VOLUMEDOWN: u16 = 114;
#[cfg(any(target_os = "linux", test))]
const KEY_VOLUMEUP: u16 = 115;

/// 解析 `wpctl get-volume @DEFAULT_AUDIO_SINK@` 的输出：
/// `Volume: 0.45` / `Volume: 0.45 [MUTED]` → `(45, muted)`。
#[cfg(any(target_os = "linux", test))]
fn parse_wpctl_volume(text: &str) -> Option<(u32, bool)> {
    let line = text.lines().map(str::trim).find(|line| line.starts_with("Volume:"))?;
    let rest = line.trim_start_matches("Volume:").trim();
    let token = rest.split_whitespace().next()?;
    let volume: f32 = token.parse().ok()?;
    if !volume.is_finite() {
        return None;
    }
    let percent = (volume * 100.0).round().clamp(0.0, 100.0) as u32;
    let muted = rest.to_ascii_uppercase().contains("[MUTED]");
    Some((percent, muted))
}

/// 下一个 5% 整数档位：42 上 → 45、下 → 40；0 下不变、100 上不变。
#[cfg(any(target_os = "linux", test))]
fn step_percent(current: u32, up: bool) -> u32 {
    let current = current.min(100);
    if up {
        ((current / STEP_PERCENT + 1) * STEP_PERCENT).min(100)
    } else {
        (current.saturating_sub(1) / STEP_PERCENT) * STEP_PERCENT
    }
}

/// 解析 sysfs `capabilities/key` 的十六进制位图（内核算打印为高位字在前）。
#[cfg(any(target_os = "linux", test))]
fn supports_key_bitmap(bitmap_hex: &str, code: u16) -> bool {
    let words: Vec<&str> = bitmap_hex.split_whitespace().collect();
    let idx = (code / 64) as usize;
    let bit = (code % 64) as u32;
    let Some(word) = words.len().checked_sub(1 + idx).and_then(|i| words.get(i)) else {
        return false;
    };
    u64::from_str_radix(word, 16).map(|v| v & (1u64 << bit) != 0).unwrap_or(false)
}

/// 预览用：直接点亮浮窗（`--demo --volume-hud [percent]`），不自动隐藏。
pub(crate) fn show_preview(ui: &App, percent: u32, muted: bool) {
    let percent = percent.min(100);
    let muted = muted || percent == 0;
    let g = ui.global::<Ui>();
    g.set_volume_level(percent as f32);
    g.set_volume_text(if muted { "静音".to_string() } else { format!("{percent}%") }.into());
    g.set_volume_muted(muted);
    g.set_volume_visible(true);
}

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::HashMap;
    use std::fs::{self, File};
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::unix::io::AsRawFd;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::thread;
    use std::time::{Duration, Instant};

    use slint::{ComponentHandle, Weak};

    use super::{KEY_VOLUMEDOWN, KEY_VOLUMEUP, parse_wpctl_volume, step_percent, supports_key_bitmap};
    use crate::runtime::{read_screen_on, spawn_named, tracing_or_log};
    use crate::{App, Ui};

    const EV_KEY: u16 = 1;
    /// 音量浮窗在最后一次调整后保持显示的时间。
    const HUD_DURATION: Duration = Duration::from_millis(1600);
    const SCAN_INTERVAL: Duration = Duration::from_secs(2);
    const KEY_REPEAT_DELAY: Duration = Duration::from_millis(450);
    const KEY_REPEAT_INTERVAL: Duration = Duration::from_millis(120);
    const WPCTL: &str = "/usr/bin/wpctl";

    static STARTED: AtomicBool = AtomicBool::new(false);
    /// 浮窗隐藏定时器代次：新的按键让旧定时器失效。
    static HUD_GEN: AtomicU64 = AtomicU64::new(0);

    #[repr(C)]
    #[derive(Debug, Clone, Copy)]
    struct InputEvent {
        tv_sec: i64,
        tv_usec: i64,
        ev_type: u16,
        ev_code: u16,
        ev_value: i32,
    }

    struct KeyDev {
        path: String,
        name: String,
    }

    struct OpenDev {
        file: File,
        path: String,
        name: String,
    }

    /// 启动音量键监听；重复调用安全。
    pub(super) fn init(w: Weak<App>) {
        if STARTED.swap(true, Ordering::SeqCst) {
            return;
        }
        let (tx, rx) = mpsc::channel::<i32>();
        if !spawn_named("volume-worker", move || worker_loop(w, rx)) {
            STARTED.store(false, Ordering::SeqCst);
            return;
        }
        if !spawn_named("volume-keys", move || listener_loop(tx)) {
            STARTED.store(false, Ordering::SeqCst);
        }
    }

    fn find_volume_devices() -> Vec<KeyDev> {
        let mut out = Vec::new();
        let Ok(entries) = fs::read_dir("/sys/class/input") else {
            return out;
        };
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let Some(file_name) = file_name.to_str() else { continue };
            if !file_name.starts_with("event") {
                continue;
            }
            let sys = entry.path();
            let cap = fs::read_to_string(sys.join("device/capabilities/key")).unwrap_or_default();
            if cap.trim().is_empty() {
                continue;
            }
            let up = supports_key_bitmap(&cap, KEY_VOLUMEUP);
            let down = supports_key_bitmap(&cap, KEY_VOLUMEDOWN);
            if !up && !down {
                continue;
            }
            let name = fs::read_to_string(sys.join("device/name")).unwrap_or_default().trim().to_string();
            let lower = name.to_lowercase();
            // 耳机孔/手柄等设备会把线控按键映射成音量键，容易产生伪事件 → 跳过。
            if lower.contains("headset") || lower.contains("jack") || lower.contains("hdmi") {
                continue;
            }
            out.push(KeyDev { path: format!("/dev/input/{file_name}"), name });
        }
        out.sort_by(|a, b| a.path.cmp(&b.path));
        out
    }

    fn open_device(dev: &KeyDev) -> Result<OpenDev, String> {
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&dev.path)
            .map_err(|e| format!("打开 {} 失败：{e}", dev.path))?;
        Ok(OpenDev { file, path: dev.path.clone(), name: dev.name.clone() })
    }

    fn listener_loop(tx: Sender<i32>) {
        let mut files: Vec<OpenDev> = Vec::new();
        let mut last_scan = Instant::now() - SCAN_INTERVAL;
        let mut pressed: HashMap<u16, Instant> = HashMap::new();
        let mut warned_empty = false;

        loop {
            let now = Instant::now();
            if now.duration_since(last_scan) >= SCAN_INTERVAL {
                last_scan = now;
                let devs = find_volume_devices();
                if devs.is_empty() && !warned_empty {
                    tracing_or_log("音量键监听：未发现音量键设备（每 2s 自动重试）");
                    warned_empty = true;
                }
                for dev in devs {
                    if files.iter().any(|f| f.path == dev.path) {
                        continue;
                    }
                    match open_device(&dev) {
                        Ok(opened) => {
                            tracing_or_log(&format!("音量键监听 → {} ({})", opened.path, opened.name));
                            files.push(opened);
                            warned_empty = false;
                        }
                        Err(e) => tracing_or_log(&format!("音量键监听：{e}")),
                    }
                }
            }

            // 长按连发：设备本身（gpio-keys）不上报 EV_REP，这里补一个软连发。
            let now = Instant::now();
            let mut fired: Vec<u16> = Vec::new();
            for (&code, next_repeat) in pressed.iter_mut() {
                if now >= *next_repeat {
                    fired.push(code);
                    *next_repeat = now + KEY_REPEAT_INTERVAL;
                }
            }
            for code in fired {
                let _ = tx.send(if code == KEY_VOLUMEUP { 1 } else { -1 });
            }

            if files.is_empty() {
                pressed.clear();
                thread::sleep(Duration::from_millis(500));
                continue;
            }

            let mut pfds: Vec<libc::pollfd> = files
                .iter()
                .map(|dev| libc::pollfd { fd: dev.file.as_raw_fd(), events: libc::POLLIN, revents: 0 })
                .collect();
            // poll 在按键到来时立即返回；空闲 1s 只用于周期性重扫设备，按住时缩到 40ms 走连发。
            let timeout_ms = if pressed.is_empty() { 1000 } else { 40 };
            let n = unsafe { libc::poll(pfds.as_mut_ptr(), pfds.len() as libc::nfds_t, timeout_ms) };
            if n <= 0 {
                continue;
            }

            let mut dead: Vec<usize> = Vec::new();
            for (i, pfd) in pfds.iter().enumerate() {
                if pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                    dead.push(i);
                    continue;
                }
                if pfd.revents & libc::POLLIN == 0 {
                    continue;
                }
                let file = &mut files[i].file;
                let mut buf = [0u8; std::mem::size_of::<InputEvent>()];
                loop {
                    match file.read_exact(&mut buf) {
                        Ok(()) => {
                            let ev: InputEvent = unsafe { std::mem::transmute(buf) };
                            if ev.ev_type != EV_KEY {
                                continue;
                            }
                            let delta = match ev.ev_code {
                                KEY_VOLUMEUP => Some(1),
                                KEY_VOLUMEDOWN => Some(-1),
                                _ => None,
                            };
                            match ev.ev_value {
                                1 => {
                                    if let Some(delta) = delta {
                                        let _ = tx.send(delta);
                                        pressed.insert(ev.ev_code, Instant::now() + KEY_REPEAT_DELAY);
                                    }
                                }
                                0 => {
                                    pressed.remove(&ev.ev_code);
                                }
                                _ => {}
                            }
                        }
                        Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                        Err(_) => {
                            dead.push(i);
                            break;
                        }
                    }
                }
            }
            dead.sort_unstable();
            dead.dedup();
            for i in dead.into_iter().rev() {
                let dev = files.remove(i);
                tracing_or_log(&format!("音量键设备失效 → {} ({})", dev.path, dev.name));
            }
            if files.is_empty() {
                pressed.clear();
            }
        }
    }

    fn worker_loop(w: Weak<App>, rx: Receiver<i32>) {
        while let Ok(delta) = rx.recv() {
            match step_volume(delta) {
                Ok((percent, muted)) => {
                    let dir = if delta > 0 { "音量+" } else { "音量-" };
                    let screen_on = read_screen_on();
                    tracing_or_log(&format!(
                        "音量键 {dir} → {percent}%{}{}",
                        if muted { "（静音）" } else { "" },
                        if screen_on { "" } else { "（熄屏，不显示浮窗）" }
                    ));
                    if screen_on {
                        let _ = w.upgrade_in_event_loop(move |ui| show_hud_on(&ui, percent, muted));
                    }
                }
                Err(e) => tracing_or_log(&format!("音量键调整失败：{e}")),
            }
        }
    }

    /// 调整默认输出 sink：读取当前音量 → 落到下一个 5% 档位 → 音量上时解除静音。
    fn step_volume(delta: i32) -> Result<(u32, bool), String> {
        let out = run_wpctl(&["get-volume", "@DEFAULT_AUDIO_SINK@"])?;
        let (current, was_muted) = parse_wpctl_volume(&out).ok_or_else(|| format!("无法解析 wpctl 输出：{out:?}"))?;
        let up = delta > 0;
        let next = step_percent(current, up);
        let volume_arg = format!("{:.2}", next as f32 / 100.0);
        run_wpctl(&["set-volume", "@DEFAULT_AUDIO_SINK@", &volume_arg])?;
        let mut muted = was_muted;
        if up {
            run_wpctl(&["set-mute", "@DEFAULT_AUDIO_SINK@", "0"])?;
            muted = false;
        }
        Ok((next, muted || next == 0))
    }

    fn pipewire_runtime_dir() -> String {
        // 面板以 root 运行，没有登录会话的 XDG_RUNTIME_DIR；PipeWire 属于桌面用户（/run/user/<uid>）。
        if let Ok(entries) = fs::read_dir("/run/user") {
            for entry in entries.flatten() {
                let dir = entry.path();
                if dir.join("pipewire-0").exists() {
                    return dir.to_string_lossy().into_owned();
                }
            }
        }
        if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR")
            && !dir.is_empty()
        {
            return dir;
        }
        "/run/user/1000".to_string()
    }

    fn run_wpctl(args: &[&str]) -> Result<String, String> {
        let wpctl = if Path::new(WPCTL).exists() { WPCTL } else { "wpctl" };
        let output = std::process::Command::new(wpctl)
            .args(args)
            .env("XDG_RUNTIME_DIR", pipewire_runtime_dir())
            .env("LC_ALL", "C")
            .output()
            .map_err(|e| format!("wpctl 启动失败：{e}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
            return Err(if stderr.is_empty() { stdout } else { stderr });
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    }

    pub(super) fn show_hud_on(ui: &App, percent: u32, muted: bool) {
        let g = ui.global::<Ui>();
        g.set_volume_level(percent as f32);
        g.set_volume_text(if muted { "静音".to_string() } else { format!("{percent}%") }.into());
        g.set_volume_muted(muted);
        g.set_volume_visible(true);

        let gen_id = HUD_GEN.fetch_add(1, Ordering::Relaxed) + 1;
        let weak = ui.as_weak();
        slint::Timer::single_shot(HUD_DURATION, move || {
            if HUD_GEN.load(Ordering::Relaxed) != gen_id {
                return;
            }
            if let Some(ui) = weak.upgrade() {
                ui.global::<Ui>().set_volume_visible(false);
            }
        });
    }
}

/// 启动音量键监听（仅 Linux 真机；macOS 预览为空操作）。
#[cfg(target_os = "linux")]
pub(crate) fn init(w: slint::Weak<App>) {
    linux::init(w);
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn init(_w: slint::Weak<App>) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_wpctl_volume_reads_level_and_mute() {
        assert_eq!(parse_wpctl_volume("Volume: 0.45\n"), Some((45, false)));
        assert_eq!(parse_wpctl_volume("Volume: 1.00 [MUTED]\n"), Some((100, true)));
        assert_eq!(parse_wpctl_volume("  Volume: 0.00  [MUTED]  "), Some((0, true)));
        assert_eq!(parse_wpctl_volume("Volume: 0.456"), Some((46, false)));
        assert_eq!(parse_wpctl_volume(""), None);
        assert_eq!(parse_wpctl_volume("Volume: nope"), None);
    }

    #[test]
    fn step_percent_quantizes_to_five() {
        assert_eq!(step_percent(0, true), 5);
        assert_eq!(step_percent(42, true), 45);
        assert_eq!(step_percent(45, true), 50);
        assert_eq!(step_percent(99, true), 100);
        assert_eq!(step_percent(100, true), 100);
        assert_eq!(step_percent(42, false), 40);
        assert_eq!(step_percent(40, false), 35);
        assert_eq!(step_percent(5, false), 0);
        assert_eq!(step_percent(0, false), 0);
    }

    #[test]
    fn supports_key_bitmap_matches_perseus_devices() {
        // pm8941_resin：只有 KEY_VOLUMEDOWN(114 = word1 bit50)
        let resin = "4000000000000 0";
        assert!(supports_key_bitmap(resin, KEY_VOLUMEDOWN));
        assert!(!supports_key_bitmap(resin, KEY_VOLUMEUP));
        // gpio-keys：KEY_VOLUMEUP(115 = word1 bit51) + 一个高位自定义键
        let gpio = "2000000000000 0 0 0 0 0 0 0 8000000000000 0";
        assert!(supports_key_bitmap(gpio, KEY_VOLUMEUP));
        assert!(!supports_key_bitmap(gpio, KEY_VOLUMEDOWN));
        assert!(!supports_key_bitmap("0", KEY_VOLUMEUP));
        assert!(!supports_key_bitmap("", KEY_VOLUMEUP));
    }
}

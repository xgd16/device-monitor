//! 轻触震动反馈：自绘键盘按键按下时给一次 12ms / 20% 轻震。
//!
//! 不走服务端 `/api/hardware/vibrate`：那条路径每次都要 spawn 外部 `vibrate` 进程并
//! 至少阻塞 50ms，打字会明显滞后。这里在面板进程内直接打开 haptics 输入设备
//! 的 evdev 节点，启动时上传一个短促 FF_RUMBLE 效果，按键时只写一条 24 字节 EV_FF
//! play 事件（微秒级），且只在按下时触发（不跟 clicked 等抬手）。
//! 非 Linux（macOS 预览）或找不到马达时静默 no-op。

#[cfg(target_os = "linux")]
mod linux {
    use std::fs::{self, File, OpenOptions};
    use std::io::Write;
    use std::os::unix::io::AsRawFd;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    use crate::runtime::tracing_or_log;

    /// 轻震参数：12ms、20% 强度（默认 `vibrate 200 100` 明显更重）。
    const TAP_MS: u16 = 12;
    const TAP_STRENGTH_PCT: u32 = 20;

    const HAPTIC_DEVICE_NAMES: &[&str] = &["spmi_haptics", "pmi8998_haptics"];
    const FF_RUMBLE: u16 = 0x50;
    const EV_FF: u16 = 0x15;
    /// `_IOW('E', 0x80, struct ff_effect)`：arm64 上 ff_effect 为 48 字节（union 8 字节对齐）。
    const EVIOCSFF: libc::c_ulong = 0x4030_4580;

    struct Engine {
        file: File,
        effect_id: i16,
    }

    static ENGINE: Mutex<Option<Engine>> = Mutex::new(None);
    static READY: AtomicBool = AtomicBool::new(false);

    pub fn init() {
        let path = match find_device() {
            Ok(path) => path,
            Err(e) => {
                tracing_or_log(&format!("触觉反馈未启用：{e}"));
                return;
            }
        };
        match Engine::open(&path) {
            Ok(engine) => {
                *ENGINE.lock().unwrap_or_else(|e| e.into_inner()) = Some(engine);
                READY.store(true, Ordering::Release);
                tracing_or_log(&format!("触觉反馈 → {path}（{TAP_MS}ms / {TAP_STRENGTH_PCT}%）"));
            }
            Err(e) => tracing_or_log(&format!("触觉反馈未启用：{path}: {e}")),
        }
    }

    pub fn tap() {
        if !READY.load(Ordering::Acquire) {
            return;
        }
        let mut guard = ENGINE.lock().unwrap_or_else(|e| e.into_inner());
        let Some(engine) = guard.as_mut() else { return };
        if let Err(e) = engine.play() {
            *guard = None;
            READY.store(false, Ordering::Release);
            tracing_or_log(&format!("触觉反馈写入失败，已停用：{e}"));
        }
    }

    fn find_device() -> Result<String, String> {
        let entries = fs::read_dir("/sys/class/input").map_err(|e| format!("读取 /sys/class/input 失败：{e}"))?;
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if !name.starts_with("event") {
                continue;
            }
            let sys_name = entry.path().join("device/name");
            let dev_name = fs::read_to_string(sys_name).unwrap_or_default();
            if HAPTIC_DEVICE_NAMES.contains(&dev_name.trim()) {
                return Ok(format!("/dev/input/{name}"));
            }
        }
        Err(format!("未找到 haptics 输入设备（{}）", HAPTIC_DEVICE_NAMES.join(" / ")))
    }

    impl Engine {
        fn open(path: &str) -> Result<Self, String> {
            let file = OpenOptions::new().write(true).open(path).map_err(|e| format!("打开失败：{e}"))?;
            // struct ff_effect（48 字节）：type@0、id@2（-1 = 新建）、replay.length@10、
            // u.rumble.strong_magnitude@16 / weak_magnitude@18（union 按 8 字节对齐）。
            let mut effect = [0u8; 48];
            effect[0..2].copy_from_slice(&FF_RUMBLE.to_le_bytes());
            effect[2..4].copy_from_slice(&(-1i16).to_le_bytes());
            effect[10..12].copy_from_slice(&TAP_MS.to_le_bytes());
            let magnitude = (TAP_STRENGTH_PCT.min(100) * 0xFFFF / 100) as u16;
            effect[16..18].copy_from_slice(&magnitude.to_le_bytes());
            effect[18..20].copy_from_slice(&magnitude.to_le_bytes());
            let ret = unsafe { libc::ioctl(file.as_raw_fd(), EVIOCSFF as _, effect.as_mut_ptr()) };
            if ret < 0 {
                return Err(format!("EVIOCSFF 失败：{}", std::io::Error::last_os_error()));
            }
            let effect_id = i16::from_le_bytes([effect[2], effect[3]]);
            if effect_id < 0 {
                return Err(format!("EVIOCSFF 返回无效 effect id：{effect_id}"));
            }
            Ok(Self { file, effect_id })
        }

        fn play(&mut self) -> std::io::Result<()> {
            // struct input_event（24 字节）：timeval 全 0 即可，type@16 = EV_FF，
            // code@18 = effect id，value@20 = 1（开始播放；内核按 replay.length 自动停）。
            let mut event = [0u8; 24];
            event[16..18].copy_from_slice(&EV_FF.to_le_bytes());
            event[18..20].copy_from_slice(&self.effect_id.to_le_bytes());
            event[20..24].copy_from_slice(&1i32.to_le_bytes());
            let n = self.file.write(&event)?;
            if n == event.len() {
                Ok(())
            } else {
                Err(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    format!("evdev 写入不完整：{n}/{}", event.len()),
                ))
            }
        }
    }
}

/// 启动时发现并打开 haptics 输入设备，上传轻震效果；失败只记一条日志，不影响面板。
#[cfg(target_os = "linux")]
pub fn init() {
    linux::init();
}

#[cfg(not(target_os = "linux"))]
pub fn init() {}

/// 一次轻震（键盘按下）：只写一条 EV_FF play 事件，非 Linux 为空操作。
#[cfg(target_os = "linux")]
pub fn tap() {
    linux::tap();
}

#[cfg(not(target_os = "linux"))]
pub fn tap() {}

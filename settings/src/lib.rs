//! 运行时设置与少量持久状态，统一存 SQLite `settings` 表。
//!
//! 之前这些值散落在工作目录下的十几个单行文本文件里（refresh_secs.txt、
//! rotation.txt、panel-*.txt、battery_*.txt）。现在统一进 `device_monitor.db`
//! 的 `settings(key, value, updated_at)` 表，服务端、物理屏面板和启动器共用。
//!
//! 约定：
//! - 值一律以 TEXT 存储，调用方通过下面的 typed getter 解析；
//! - 缺失、非法或类型不符时**回落默认值**，与旧文本文件的行为一致；
//! - 首次打开时把旧文件导入数据库，成功导入后删除旧文件（迁移见 `LEGACY_FILES`）。

use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;
use std::sync::{Mutex, OnceLock};

/// 默认数据库文件名（相对进程工作目录）。
pub const DEFAULT_DB_FILE: &str = "device_monitor.db";

/// 生效的数据库路径；可用 `DEVICE_MONITOR_DB` 覆盖（启动器/服务/面板共用）。
pub fn db_path() -> String {
    std::env::var("DEVICE_MONITOR_DB")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| DEFAULT_DB_FILE.to_string())
}

// ── key 常量 ─────────────────────────────────────────────────────────

pub const KEY_REFRESH_SECS: &str = "ui.refresh_secs";
pub const KEY_ROTATION: &str = "display.rotation";
pub const KEY_ORIENTATION: &str = "display.orientation";
pub const KEY_FLIP: &str = "display.flip";
pub const KEY_BRIGHTNESS: &str = "display.brightness";
pub const KEY_THEME: &str = "display.theme";
pub const KEY_SUSPEND_ON_SCREEN_OFF: &str = "power.suspend_on_screen_off";
pub const KEY_GPS_ENABLED: &str = "network.gps_enabled";
pub const KEY_BLUETOOTH_ENABLED: &str = "network.bluetooth_enabled";
pub const KEY_BATTERY_EFFECTIVE_MAX_PCT: &str = "battery.effective_max_pct";
pub const KEY_BATTERY_SESSION_PEAK_PCT: &str = "battery.session_peak_pct";
pub const KEY_BATTERY_LOW_STREAK: &str = "battery.low_streak";
pub const KEY_BATTERY_SESSION_DONE: &str = "battery.session_done";
pub const KEY_BATTERY_CAPACITY_MAH: &str = "battery.capacity_mah";
pub const KEY_BATTERY_DISCHARGE: &str = "battery.discharge";

// ── 允许值与默认值 ───────────────────────────────────────────────────

/// 允许的界面刷新间隔（秒），1 秒已是最快档。
pub const REFRESH_CHOICES: &[u64] = &[1, 3, 5, 10];
pub const DEFAULT_REFRESH_SECS: u64 = 5;

/// 横屏朝向标识。存字符串，避免以后加反射/新朝向时数字含义漂移。
pub const ROTATION_CHOICES: &[&str] = &["rot90", "rot270"];
pub const DEFAULT_ROTATION: &str = "rot90";

/// 物理摆位：横屏（默认）或竖屏。
pub const ORIENTATION_CHOICES: &[&str] = &["landscape", "portrait"];
pub const DEFAULT_ORIENTATION: &str = "landscape";

/// 亮度下限（%）：2% ≈ 41/2047，仍可见；再低在强光下等于黑屏，且触摸再也调不回来。
pub const MIN_BRIGHTNESS: u32 = 2;

/// 旧版单行文本文件 → 新 key。启动时一次性导入并删除文件。
const LEGACY_FILES: &[(&str, &str)] = &[
    (KEY_REFRESH_SECS, "refresh_secs.txt"),
    (KEY_ROTATION, "rotation.txt"),
    (KEY_THEME, "panel-theme.txt"),
    (KEY_BRIGHTNESS, "panel-brightness.txt"),
    (KEY_ORIENTATION, "panel-orientation.txt"),
    (KEY_FLIP, "panel-flip.txt"),
    (KEY_SUSPEND_ON_SCREEN_OFF, "panel-suspend.txt"),
    (KEY_GPS_ENABLED, "panel-gps.txt"),
    (KEY_BLUETOOTH_ENABLED, "panel-bluetooth.txt"),
    (KEY_BATTERY_EFFECTIVE_MAX_PCT, "battery_effective_max.txt"),
    (KEY_BATTERY_SESSION_PEAK_PCT, "battery_session_peak.txt"),
    (KEY_BATTERY_LOW_STREAK, "battery_low_streak.txt"),
    (KEY_BATTERY_SESSION_DONE, "battery_session_done.txt"),
    (KEY_BATTERY_CAPACITY_MAH, "battery_capacity_mah.txt"),
    (KEY_BATTERY_DISCHARGE, "battery_discharge.txt"),
];

/// 旧屏 TUI 的遗留文件：不再有任何读取方，迁移时直接删除。
const LEGACY_DELETE_ONLY: &[&str] = &["theme.txt"];

// ── 存储 ─────────────────────────────────────────────────────────────

/// 线程安全的 settings 访问器（内部 Mutex 保护 SQLite 连接）。
pub struct Settings {
    conn: Mutex<Connection>,
}

impl Settings {
    /// 打开（不存在则创建）设置库，并完成旧文本文件迁移。
    pub fn open(path: &str) -> Result<Self, String> {
        let conn = Connection::open(path).map_err(|e| format!("打开设置库 {path} 失败: {e}"))?;
        init_schema(&conn)?;
        let store = Self { conn: Mutex::new(conn) };
        store.migrate_legacy(Path::new("."));
        Ok(store)
    }

    /// 按 `DEVICE_MONITOR_DB`（缺省 device_monitor.db）打开。
    pub fn open_default() -> Result<Self, String> {
        Self::open(&db_path())
    }

    /// 内存库：测试或数据库不可用时的降级（不持久化）。
    pub fn open_in_memory() -> Result<Self, String> {
        let conn = Connection::open_in_memory().map_err(|e| format!("打开内存设置库失败: {e}"))?;
        init_schema(&conn)?;
        Ok(Self { conn: Mutex::new(conn) })
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Connection>, String> {
        self.conn.lock().map_err(|_| "设置库锁已中毒".to_string())
    }

    /// 读取原始字符串；不存在返回 None。
    pub fn get(&self, key: &str) -> Option<String> {
        let conn = self.lock().ok()?;
        conn.query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| {
            row.get::<_, String>(0)
        })
        .optional()
        .ok()
        .flatten()
    }

    /// 写入/覆盖一个值。
    pub fn set(&self, key: &str, value: &str) -> Result<(), String> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO settings (key, value, updated_at) VALUES (?1, ?2, strftime('%s','now'))
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            params![key, value],
        )
        .map(|_| ())
        .map_err(|e| format!("写入设置 {key} 失败: {e}"))
    }

    /// 仅在 key 不存在时写入；返回是否真正插入。
    fn insert_if_absent(&self, key: &str, value: &str) -> Result<bool, String> {
        let conn = self.lock()?;
        let changed = conn
            .execute(
                "INSERT OR IGNORE INTO settings (key, value, updated_at)
                 VALUES (?1, ?2, strftime('%s','now'))",
                params![key, value],
            )
            .map_err(|e| format!("迁移设置 {key} 失败: {e}"))?;
        Ok(changed > 0)
    }

    /// 删除一个 key。
    pub fn remove(&self, key: &str) -> Result<(), String> {
        let conn = self.lock()?;
        conn.execute("DELETE FROM settings WHERE key = ?1", [key])
            .map(|_| ())
            .map_err(|e| format!("删除设置 {key} 失败: {e}"))
    }

    /// 列出全部键值（调试 / `device-monitor-config list`）。
    pub fn all(&self) -> Result<Vec<(String, String)>, String> {
        let conn = self.lock()?;
        let mut stmt =
            conn.prepare("SELECT key, value FROM settings ORDER BY key").map_err(|e| format!("查询设置失败: {e}"))?;
        let rows = stmt
            .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))
            .map_err(|e| format!("查询设置失败: {e}"))?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|e| format!("读取设置失败: {e}"))
    }

    /// 把 `dir` 下的旧单行文本文件导入数据库并删除。
    ///
    /// 已有 key 时以数据库为准（旧文件只清理、不覆盖）；写库失败则保留文件，
    /// 下次启动再试。返回实际导入的条数。
    pub fn migrate_legacy(&self, dir: &Path) -> usize {
        let mut imported = 0;
        for (key, file) in LEGACY_FILES {
            let path = dir.join(file);
            let Ok(raw) = std::fs::read_to_string(&path) else {
                continue;
            };
            let value = raw.trim();
            // 兼容更老版本：rotation.txt 可能只写 90 / 270。
            let value = match (*key, value) {
                (KEY_ROTATION, "90") => "rot90",
                (KEY_ROTATION, "270") => "rot270",
                _ => value,
            };
            if !value.is_empty() && self.get(key).is_none() {
                match self.insert_if_absent(key, value) {
                    Ok(true) => imported += 1,
                    Ok(false) => {}
                    Err(_) => continue, // 保留文件，下次启动再迁移
                }
            }
            let _ = std::fs::remove_file(&path);
        }
        for file in LEGACY_DELETE_ONLY {
            let _ = std::fs::remove_file(dir.join(file));
        }
        imported
    }

    // ── typed getter ────────────────────────────────────────────────

    pub fn get_u64(&self, key: &str) -> Option<u64> {
        self.get(key)?.trim().parse().ok()
    }

    pub fn get_u8(&self, key: &str) -> Option<u8> {
        self.get(key)?.trim().parse().ok()
    }

    pub fn get_u32(&self, key: &str) -> Option<u32> {
        self.get(key)?.trim().parse().ok()
    }

    pub fn get_f64(&self, key: &str) -> Option<f64> {
        self.get(key)?.trim().parse().ok()
    }

    pub fn get_bool(&self, key: &str) -> Option<bool> {
        match self.get(key)?.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "on" => Some(true),
            "0" | "false" | "off" => Some(false),
            _ => None,
        }
    }

    pub fn set_bool(&self, key: &str, value: bool) -> Result<(), String> {
        self.set(key, if value { "1" } else { "0" })
    }

    // ── 界面刷新间隔 ────────────────────────────────────────────────

    pub fn refresh_secs(&self) -> u64 {
        self.get_u64(KEY_REFRESH_SECS).filter(|v| REFRESH_CHOICES.contains(v)).unwrap_or(DEFAULT_REFRESH_SECS)
    }

    pub fn set_refresh_secs(&self, secs: u64) -> Result<(), String> {
        if !REFRESH_CHOICES.contains(&secs) {
            return Err(format!("刷新间隔仅支持 {REFRESH_CHOICES:?} 秒"));
        }
        self.set(KEY_REFRESH_SECS, &secs.to_string())
    }

    // ── 物理屏朝向 ──────────────────────────────────────────────────

    /// 横屏朝向（rot90 / rot270），缺失或非法回落 rot90。
    pub fn rotation(&self) -> String {
        self.get(KEY_ROTATION)
            .map(|s| s.trim().to_string())
            .filter(|s| ROTATION_CHOICES.contains(&s.as_str()))
            .unwrap_or_else(|| DEFAULT_ROTATION.to_string())
    }

    pub fn set_rotation(&self, rot: &str) -> Result<(), String> {
        if !ROTATION_CHOICES.contains(&rot) {
            return Err(format!("朝向仅支持 {ROTATION_CHOICES:?}"));
        }
        self.set(KEY_ROTATION, rot)
    }

    pub fn rot270(&self) -> bool {
        self.rotation() == "rot270"
    }

    pub fn orientation(&self) -> String {
        self.get(KEY_ORIENTATION)
            .map(|s| s.trim().to_string())
            .filter(|s| ORIENTATION_CHOICES.contains(&s.as_str()))
            .unwrap_or_else(|| DEFAULT_ORIENTATION.to_string())
    }

    pub fn portrait(&self) -> bool {
        self.orientation() == "portrait"
    }

    pub fn set_orientation(&self, mode: &str) -> Result<(), String> {
        if !ORIENTATION_CHOICES.contains(&mode) {
            return Err(format!("方向仅支持 {ORIENTATION_CHOICES:?}"));
        }
        self.set(KEY_ORIENTATION, mode)
    }

    pub fn flip(&self) -> bool {
        self.get_bool(KEY_FLIP).unwrap_or(false)
    }

    pub fn set_flip(&self, flip: bool) -> Result<(), String> {
        self.set_bool(KEY_FLIP, flip)
    }

    /// 由「横屏朝向 + 竖屏 + 反转」算出的最终 KMS 旋转（0/90/180/270）。
    /// 与启动器和面板必须保持同一套算法。
    pub fn effective_rotation(&self) -> u32 {
        effective_kms_rotation(&self.rotation(), self.portrait(), self.flip())
    }

    // ── 主题 / 亮度 ─────────────────────────────────────────────────

    pub fn theme_is_dark(&self) -> bool {
        self.get(KEY_THEME).map(|s| s.trim() != "light").unwrap_or(true)
    }

    pub fn set_theme_dark(&self, dark: bool) -> Result<(), String> {
        self.set(KEY_THEME, if dark { "dark" } else { "light" })
    }

    /// 上次下发成功的亮度（2–100）；缺失或非法返回 None。
    pub fn brightness(&self) -> Option<u32> {
        self.get_u32(KEY_BRIGHTNESS).map(|v| v.clamp(MIN_BRIGHTNESS, 100))
    }

    pub fn set_brightness(&self, percent: u32) -> Result<(), String> {
        self.set(KEY_BRIGHTNESS, &percent.clamp(MIN_BRIGHTNESS, 100).to_string())
    }

    // ── 熄屏 suspend / GPS / 蓝牙 ───────────────────────────────────

    /// 熄屏自动 suspend：默认关闭，显式 opt-in（防「黑屏 + 睡眠」卡死）。
    pub fn suspend_on_screen_off(&self) -> bool {
        self.get_bool(KEY_SUSPEND_ON_SCREEN_OFF).unwrap_or(false)
    }

    pub fn gps_enabled(&self) -> Option<bool> {
        self.get_bool(KEY_GPS_ENABLED)
    }

    pub fn set_gps_enabled(&self, enabled: bool) -> Result<(), String> {
        self.set_bool(KEY_GPS_ENABLED, enabled)
    }

    pub fn bluetooth_enabled(&self) -> Option<bool> {
        self.get_bool(KEY_BLUETOOTH_ENABLED)
    }

    pub fn set_bluetooth_enabled(&self, enabled: bool) -> Result<(), String> {
        self.set_bool(KEY_BLUETOOTH_ENABLED, enabled)
    }

    // ── 电池学习状态 ────────────────────────────────────────────────
    // 语义与旧 battery_*.txt 完全一致：缺失时 0（effective_max 由调用方回落 100）。

    pub fn battery_effective_max_pct(&self) -> u8 {
        self.get_u8(KEY_BATTERY_EFFECTIVE_MAX_PCT).unwrap_or(0)
    }

    pub fn set_battery_effective_max_pct(&self, value: u8) -> Result<(), String> {
        self.set(KEY_BATTERY_EFFECTIVE_MAX_PCT, &value.to_string())
    }

    pub fn battery_session_peak_pct(&self) -> u8 {
        self.get_u8(KEY_BATTERY_SESSION_PEAK_PCT).unwrap_or(0)
    }

    pub fn set_battery_session_peak_pct(&self, value: u8) -> Result<(), String> {
        self.set(KEY_BATTERY_SESSION_PEAK_PCT, &value.to_string())
    }

    pub fn battery_low_streak(&self) -> u8 {
        self.get_u8(KEY_BATTERY_LOW_STREAK).unwrap_or(0)
    }

    pub fn set_battery_low_streak(&self, value: u8) -> Result<(), String> {
        self.set(KEY_BATTERY_LOW_STREAK, &value.to_string())
    }

    pub fn battery_session_done(&self) -> u8 {
        self.get_u8(KEY_BATTERY_SESSION_DONE).unwrap_or(0)
    }

    pub fn set_battery_session_done(&self, value: u8) -> Result<(), String> {
        self.set(KEY_BATTERY_SESSION_DONE, &value.to_string())
    }

    pub fn battery_capacity_mah(&self) -> f64 {
        self.get_f64(KEY_BATTERY_CAPACITY_MAH).unwrap_or(0.0)
    }

    pub fn set_battery_capacity_mah(&self, value: f64) -> Result<(), String> {
        self.set(KEY_BATTERY_CAPACITY_MAH, &format!("{value:.1}"))
    }

    /// 放电会话积分：`"起始SOC 累计mAh 上次时间戳 是否已测量"`。
    pub fn battery_discharge_raw(&self) -> String {
        self.get(KEY_BATTERY_DISCHARGE).unwrap_or_default()
    }

    pub fn set_battery_discharge_raw(&self, value: &str) -> Result<(), String> {
        self.set(KEY_BATTERY_DISCHARGE, value)
    }
}

fn init_schema(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        "PRAGMA busy_timeout = 3000;
         PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;

         CREATE TABLE IF NOT EXISTS settings (
             key        TEXT PRIMARY KEY NOT NULL,
             value      TEXT NOT NULL,
             updated_at INTEGER NOT NULL DEFAULT (strftime('%s','now'))
         );",
    )
    .map_err(|e| format!("初始化 settings 表失败: {e}"))
}

/// 有效 KMS 旋转（与启动器 `sync_touch_matrix` 和面板启动逻辑同一套）：
/// 横屏朝向 → 竖屏映射（90→0 / 270→180）→ 反转再加 180°。
pub fn effective_kms_rotation(base: &str, portrait: bool, flip: bool) -> u32 {
    let mut rot = match base.trim() {
        "rot270" => 270,
        _ => 90,
    };
    if portrait {
        rot = (rot + 270) % 360;
    }
    if flip {
        rot = (rot + 180) % 360;
    }
    rot
}

// ── 进程级单例 ───────────────────────────────────────────────────────

static GLOBAL: OnceLock<Settings> = OnceLock::new();
static FALLBACK: OnceLock<Settings> = OnceLock::new();

/// 初始化进程级设置库（幂等）。服务端启动时应调用并处理错误。
pub fn init(path: &str) -> Result<&'static Settings, String> {
    if let Some(store) = GLOBAL.get() {
        return Ok(store);
    }
    let store = Settings::open(path)?;
    Ok(GLOBAL.get_or_init(|| store))
}

/// 已初始化的设置库；未初始化返回 None。
pub fn try_global() -> Option<&'static Settings> {
    GLOBAL.get()
}

/// 取进程级设置库；未初始化时回落到内存库（只读默认值，不持久化）。
///
/// 面板有独立的启动路径（服务端可能还没就绪），用它保证 UI 首帧不依赖数据库；
/// 正式路径应优先调用 [`init`]。
pub fn global() -> &'static Settings {
    if let Some(store) = GLOBAL.get() {
        return store;
    }
    FALLBACK.get_or_init(|| Settings::open_in_memory().unwrap_or_else(|e| panic!("无法创建内存设置库: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("dm-settings-{tag}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn defaults_are_stable() {
        let s = Settings::open_in_memory().unwrap();
        assert_eq!(s.refresh_secs(), DEFAULT_REFRESH_SECS);
        assert_eq!(s.rotation(), "rot90");
        assert!(!s.portrait());
        assert!(!s.flip());
        assert!(s.theme_is_dark());
        assert_eq!(s.brightness(), None);
        assert!(!s.suspend_on_screen_off());
        assert_eq!(s.gps_enabled(), None);
        assert_eq!(s.battery_effective_max_pct(), 0);
        assert_eq!(s.battery_capacity_mah(), 0.0);
    }

    #[test]
    fn typed_roundtrip_and_validation() {
        let s = Settings::open_in_memory().unwrap();
        s.set_refresh_secs(10).unwrap();
        assert_eq!(s.refresh_secs(), 10);
        assert!(s.set_refresh_secs(7).is_err());
        assert_eq!(s.refresh_secs(), 10); // 非法值不落库

        s.set_rotation("rot270").unwrap();
        assert!(s.rot270());
        s.set_rotation("nope").unwrap_err();

        s.set_orientation("portrait").unwrap();
        s.set_flip(true).unwrap();
        assert_eq!(s.effective_rotation(), 0); // 270 → 180 → 反转再 +180 → 0

        s.set_theme_dark(false).unwrap();
        assert!(!s.theme_is_dark());
        s.set_brightness(1).unwrap(); // 钳到 2%
        assert_eq!(s.brightness(), Some(MIN_BRIGHTNESS));

        s.set_bool(KEY_SUSPEND_ON_SCREEN_OFF, true).unwrap();
        assert!(s.suspend_on_screen_off());
        s.set_gps_enabled(false).unwrap();
        assert_eq!(s.gps_enabled(), Some(false));
        s.set_bluetooth_enabled(true).unwrap();
        assert_eq!(s.bluetooth_enabled(), Some(true));
    }

    #[test]
    fn rotation_mapping_matches_launcher() {
        assert_eq!(effective_kms_rotation("rot90", false, false), 90);
        assert_eq!(effective_kms_rotation("rot270", false, false), 270);
        assert_eq!(effective_kms_rotation("rot90", true, false), 0);
        assert_eq!(effective_kms_rotation("rot270", true, false), 180);
        assert_eq!(effective_kms_rotation("rot90", true, true), 180);
        assert_eq!(effective_kms_rotation("rot270", false, true), 90);
        assert_eq!(effective_kms_rotation("bogus", false, false), 90);
    }

    #[test]
    fn legacy_files_are_imported_and_removed() {
        let dir = temp_dir("migrate");
        std::fs::write(dir.join("refresh_secs.txt"), "10\n").unwrap();
        std::fs::write(dir.join("rotation.txt"), "270\n").unwrap(); // 老格式：纯数字
        std::fs::write(dir.join("panel-theme.txt"), "light\n").unwrap();
        std::fs::write(dir.join("battery_capacity_mah.txt"), "2150.4\n").unwrap();
        std::fs::write(dir.join("panel-suspend.txt"), "1\n").unwrap();
        std::fs::write(dir.join("battery_discharge.txt"), "80 12.5 1765000000 0\n").unwrap();

        let s = Settings::open_in_memory().unwrap();
        assert_eq!(s.migrate_legacy(&dir), 6);

        assert_eq!(s.refresh_secs(), 10);
        assert!(s.rot270());
        assert!(!s.theme_is_dark());
        assert_eq!(s.battery_capacity_mah(), 2150.4);
        assert!(s.suspend_on_screen_off());
        assert_eq!(s.battery_discharge_raw(), "80 12.5 1765000000 0");

        for (_, file) in LEGACY_FILES {
            assert!(!dir.join(file).exists(), "{file} 应该已被删除");
        }
        assert_eq!(s.migrate_legacy(&dir), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn existing_key_wins_over_legacy_file() {
        let dir = temp_dir("existing");
        std::fs::write(dir.join("refresh_secs.txt"), "10\n").unwrap();

        let s = Settings::open_in_memory().unwrap();
        s.set_refresh_secs(1).unwrap();
        assert_eq!(s.migrate_legacy(&dir), 0);
        assert_eq!(s.refresh_secs(), 1);
        assert!(!dir.join("refresh_secs.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

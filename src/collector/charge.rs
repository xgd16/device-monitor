//! 充电来源检测：USB / 无线 / 未充电（三态，USB 优先）。
//!
//! 无线充电走 Mi Mix 3 的 IDT P922x 节点：
//! - `/sys/class/power_supply/idt/present` → 1 = 手机在无线充电板上
//! - `/sys/class/power_supply/idt/online`  → 1 = 线圈正在取电
//!
//! 三个已知的坑（之前都踩过）：
//! 1. `qcom-battery/status` 可能长期报 `Discharging`（见 `battery.rs` 里的实测
//!    记录），不能拿它判断无线充电；
//! 2. `pmi8998-charger/online` 只反映 USB 输入，无线充电时恒为 0；
//! 3. IDT 驱动不发 udev/uevent 事件，监听不到上/下充电板，只能轮询。
//!
//! 所以这里起一个后台线程按 1s 采样，连续 2 次采样一致才发布（debounce），
//! 结果缓存进原子变量：采集、API、面板随取随用，不会每次读盘。
//! `idt` 节点不存在时（非本机 / 模块未加载）静默降级为「不可用」，30s 重探。

use serde::{Deserialize, Serialize};
use std::fs;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

/// IDT 无线充电 power_supply 目录。
const IDT_DIR: &str = "/sys/class/power_supply/idt";
/// 采样间隔：驱动无事件，1s 足够跟手（面板/网页最长 5s 才刷一次）。
const POLL_INTERVAL: Duration = Duration::from_millis(1000);
/// 连续多少次采样一致才认账，滤掉线圈抖动/瞬时掉线。
const DEBOUNCE_SAMPLES: u8 = 2;
/// 节点缺失时的重探间隔，避免对着不存在的路径做无效 1s 轮询。
const MISSING_RETRY: Duration = Duration::from_secs(30);

/// 无线充电节点状态（debounce 之后的值）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WirelessStatus {
    /// `idt` 节点存在（本机有无线充电模块）
    pub available: bool,
    /// 在无线充电板上（present）
    pub present: bool,
    /// 正在无线取电（present && online）
    pub charging: bool,
}

/// 充电三态：USB 优先。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChargeSource {
    /// 未接外部电源
    #[default]
    None,
    /// USB / 有线充电
    Wired,
    /// 无线充电
    Wireless,
}

impl ChargeSource {
    /// USB 与无线同时在线时按 USB 算：USB 功率上限更高，插入 USB 通常也
    /// 意味着用户优先要快充。
    pub const fn classify(usb_online: bool, wireless_online: bool) -> Self {
        if usb_online {
            Self::Wired
        } else if wireless_online {
            Self::Wireless
        } else {
            Self::None
        }
    }

    /// 机器可读值（API 字段 `charge_source`）。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Wired => "wired",
            Self::Wireless => "wireless",
            Self::None => "none",
        }
    }

    /// 展示用三态文案。
    pub const fn label(self) -> &'static str {
        match self {
            Self::Wired => "USB 充电",
            Self::Wireless => "无线充电",
            Self::None => "未充电",
        }
    }
}

static AVAILABLE: AtomicBool = AtomicBool::new(false);
static PRESENT: AtomicBool = AtomicBool::new(false);
static CHARGING: AtomicBool = AtomicBool::new(false);
static SAMPLER: OnceLock<()> = OnceLock::new();

/// 启动无线充电采样线程（幂等）。`wireless()` 会懒启动，`main` 里也可提前调。
///
/// 启动时同步做一次采样再开线程：首帧概览/首屏不必等 1s 才看到正确的三态。
pub fn ensure_sampler() {
    SAMPLER.get_or_init(|| {
        let mut present = Debounce::new();
        let mut online = Debounce::new();
        let primed = match read_pair() {
            Some((p, o)) => {
                present.reset(p);
                online.reset(o);
                publish(true, p, p && o);
                true
            }
            None => false,
        };
        if let Err(e) =
            thread::Builder::new().name("charge-poll".into()).spawn(move || sample_loop(present, online, primed))
        {
            tracing::warn!("无线充电采样线程启动失败: {e}");
        }
    });
}

/// 读取 debounce 后的无线充电状态。
pub fn wireless() -> WirelessStatus {
    ensure_sampler();
    WirelessStatus {
        available: AVAILABLE.load(Ordering::Relaxed),
        present: PRESENT.load(Ordering::Relaxed),
        charging: CHARGING.load(Ordering::Relaxed),
    }
}

/// 当前充电来源，USB 优先。
pub fn source(usb_online: bool) -> ChargeSource {
    ChargeSource::classify(usb_online, wireless().charging)
}

/// 采样线程主体：读节点 → 防抖 → 发布。
fn sample_loop(mut present: Debounce, mut online: Debounce, mut primed: bool) {
    let mut warned_missing = false;

    loop {
        let Some((raw_present, raw_online)) = read_pair() else {
            publish(false, false, false);
            // 节点消失后重新出现时，没有可信的历史状态，首采样直接采纳
            primed = false;
            if !warned_missing {
                warned_missing = true;
                tracing::info!(
                    "无线充电节点 {IDT_DIR} 不可用，降级为「未充电」（{}s 后重探）",
                    MISSING_RETRY.as_secs()
                );
            }
            thread::sleep(MISSING_RETRY);
            continue;
        };
        if warned_missing {
            warned_missing = false;
            tracing::info!("无线充电节点 {IDT_DIR} 已出现，恢复 1s 采样");
        }
        if !primed {
            // 首次采样没有历史可防抖，直接采纳，避免开机后 1s 内误报未充电
            present.reset(raw_present);
            online.reset(raw_online);
            primed = true;
        }
        let p = present.feed(raw_present);
        let o = online.feed(raw_online);
        // 在板上但还没取电（present=1/online=0）不算充电，仍按未充电展示
        publish(true, p, p && o);
        thread::sleep(POLL_INTERVAL);
    }
}

fn publish(available: bool, present: bool, charging: bool) {
    AVAILABLE.store(available, Ordering::Relaxed);
    PRESENT.store(present, Ordering::Relaxed);
    CHARGING.store(charging, Ordering::Relaxed);
}

/// 读 present/online 两个节点；两侧都不存在（或内容都不可解析）返回 None。
fn read_pair() -> Option<(bool, bool)> {
    combine(read_flag("present"), read_flag("online"))
}

fn read_flag(name: &str) -> Option<bool> {
    parse_flag(&fs::read_to_string(format!("{IDT_DIR}/{name}")).ok()?)
}

/// `0`/`1`（允许换行）→ bool；其他内容一律视为不可用。
fn parse_flag(raw: &str) -> Option<bool> {
    match raw.trim() {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    }
}

/// 合并两个节点：缺失的一侧沿用另一侧（有的内核只暴露 present 或 online）。
fn combine(present: Option<bool>, online: Option<bool>) -> Option<(bool, bool)> {
    match (present, online) {
        (Some(p), Some(o)) => Some((p, o)),
        (Some(p), None) => Some((p, p)),
        (None, Some(o)) => Some((o, o)),
        (None, None) => None,
    }
}

/// 连续 `DEBOUNCE_SAMPLES` 次采样一致才切换输出。
#[derive(Debug)]
struct Debounce {
    out: bool,
    last: bool,
    streak: u8,
}

impl Debounce {
    const fn new() -> Self {
        Self { out: false, last: false, streak: 0 }
    }

    /// 无历史可防抖时直接采纳（开机首采样 / 节点重新出现）。
    fn reset(&mut self, value: bool) {
        self.out = value;
        self.last = value;
        self.streak = 0;
    }

    fn feed(&mut self, raw: bool) -> bool {
        if raw == self.out {
            self.last = raw;
            self.streak = 0;
            return self.out;
        }
        if raw == self.last {
            self.streak = self.streak.saturating_add(1);
        } else {
            self.last = raw;
            self.streak = 1;
        }
        if self.streak >= DEBOUNCE_SAMPLES {
            self.out = raw;
            self.streak = 0;
        }
        self.out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usb_wins_over_wireless() {
        assert_eq!(ChargeSource::classify(true, true), ChargeSource::Wired);
        assert_eq!(ChargeSource::classify(true, false), ChargeSource::Wired);
        assert_eq!(ChargeSource::classify(false, true), ChargeSource::Wireless);
        assert_eq!(ChargeSource::classify(false, false), ChargeSource::None);
    }

    #[test]
    fn source_labels_are_three_states() {
        assert_eq!(ChargeSource::Wired.label(), "USB 充电");
        assert_eq!(ChargeSource::Wireless.label(), "无线充电");
        assert_eq!(ChargeSource::None.label(), "未充电");
        assert_eq!(ChargeSource::Wired.as_str(), "wired");
        assert_eq!(ChargeSource::Wireless.as_str(), "wireless");
        assert_eq!(ChargeSource::None.as_str(), "none");
    }

    #[test]
    fn parses_only_zero_and_one() {
        assert_eq!(parse_flag("1\n"), Some(true));
        assert_eq!(parse_flag(" 0 "), Some(false));
        assert_eq!(parse_flag(""), None);
        assert_eq!(parse_flag("2"), None);
        assert_eq!(parse_flag("garbage"), None);
    }

    #[test]
    fn missing_side_falls_back_to_the_other() {
        assert_eq!(combine(Some(true), Some(false)), Some((true, false)));
        assert_eq!(combine(Some(true), None), Some((true, true)));
        assert_eq!(combine(None, Some(true)), Some((true, true)));
        assert_eq!(combine(None, None), None);
    }

    #[test]
    fn debounce_needs_two_consecutive_samples() {
        let mut d = Debounce::new();
        d.reset(false);
        assert!(!d.feed(true), "第 1 次上板还不能认");
        assert!(d.feed(true), "第 2 次上板确认");
        assert!(d.feed(false), "单次掉线不翻转");
        assert!(d.feed(true));
        assert!(d.feed(false), "第 1 次下板还不能认");
        assert!(!d.feed(false), "第 2 次下板确认");
    }

    #[test]
    fn isolated_spike_is_ignored() {
        let mut d = Debounce::new();
        d.reset(false);
        assert!(!d.feed(true));
        assert!(!d.feed(false), "回到原值后计数清零");
        assert!(!d.feed(true), "重新从 1 开始计");
        assert!(d.feed(true));
    }
}

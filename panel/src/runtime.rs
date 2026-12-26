//! 面板运行时基础设施：UI 事件循环闸门、屏幕状态、共享缓存与日志。
//!
//! 所有后台线程向 UI 的事件下发统一走 [`UiInEventLoop`]，翻页动画期间先入队、
//! 动画结束后合并刷新；终端打开期间暂停后台更新，避免隐藏页面重绘。

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use slint::{ComponentHandle, Model, ModelRc, VecModel, Weak};

use crate::clock::tick_now;
use crate::{App, Launcher, SettingsApp, Terminal, Ui, settings_app, terminal};

pub(crate) static REFRESH_REQUESTED: AtomicBool = AtomicBool::new(false);

/// 熄屏降负载：屏幕状态镜像（bl_power 事实源，true=亮）。
/// 由 screen-watch 线程维护；tick / 轮询线程据此短路，熄屏期间零重绘零拉取。
pub(crate) static SCREEN_ON: AtomicBool = AtomicBool::new(true);

// ── 翻页动画期间的 UI 更新闸门 ────────────────────────────────────────────
// Skia/wgpu（linuxkms）每次重绘都是整屏重画：后台 1Hz tick / 2s sys-poll / 15s token
// 轮询 / WS 事件如果撞上 520ms 的翻页动画，这一帧就超过 16.7ms，丢掉 vsync 造成卡顿。
// 动画期间所有后台 UI 更新只入队，动画结束后统一跑一遍（同一事件循环拍里合并成一次重绘）。
const UI_TRANSITION_HOLD: Duration = Duration::from_millis(560);

type PendingUiUpdate = Box<dyn FnOnce(&App) + Send + 'static>;

struct UiGate {
    until: Option<Instant>,
    /// 终端 App 打开期间暂停后台 UI 更新（直接丢弃，恢复后由周期轮询/补拍 tick 追上）
    paused: bool,
    pending: Vec<PendingUiUpdate>,
}

static UI_GATE: Mutex<UiGate> = Mutex::new(UiGate { until: None, paused: false, pending: Vec::new() });

/// 后台线程 → UI 事件循环的统一下发口：翻页动画期间先挂起，其余时间直投。
pub(crate) trait UiInEventLoop {
    fn ui_in_event_loop<F>(&self, func: F) -> Result<(), slint::EventLoopError>
    where
        F: FnOnce(&App) + Send + 'static;
}

impl UiInEventLoop for Weak<App> {
    fn ui_in_event_loop<F>(&self, func: F) -> Result<(), slint::EventLoopError>
    where
        F: FnOnce(&App) + Send + 'static,
    {
        {
            let mut gate = UI_GATE.lock().unwrap_or_else(|p| p.into_inner());
            if gate.paused {
                // 长时间暂停不累计闭包（避免内存增长）：终端关闭后由周期轮询与补拍 tick 刷新
                return Ok(());
            }
            if gate.until.is_some_and(|until| Instant::now() < until) {
                gate.pending.push(Box::new(func));
                return Ok(());
            }
        }
        self.upgrade_in_event_loop(move |ui| func(&ui))
    }
}

pub(crate) fn ui_transition_active() -> bool {
    let gate = UI_GATE.lock().unwrap_or_else(|p| p.into_inner());
    gate.until.is_some_and(|until| Instant::now() < until)
}

pub(crate) fn ui_background_paused() -> bool {
    let gate = UI_GATE.lock().unwrap_or_else(|p| p.into_inner());
    gate.paused
}

pub(crate) fn begin_ui_transition(w: &Weak<App>) {
    {
        let mut gate = UI_GATE.lock().unwrap_or_else(|p| p.into_inner());
        gate.until = Some(Instant::now() + UI_TRANSITION_HOLD);
    }
    let w = w.clone();
    slint::Timer::single_shot(UI_TRANSITION_HOLD + Duration::from_millis(20), move || {
        flush_ui_transition(w);
    });
}

/// 终端 App 打开：暂停后台口径的 UI 更新（终端自己的快照走 upgrade_in_event_loop 不受影响）。
pub(crate) fn pause_background_ui() {
    let mut gate = UI_GATE.lock().unwrap_or_else(|p| p.into_inner());
    gate.paused = true;
    gate.pending.clear();
}

/// 终端 App 关闭：恢复后台更新；复用 560ms 闸门等关闭动画结束，收尾时补拍 tick。
pub(crate) fn resume_background_ui(w: &Weak<App>) {
    {
        let mut gate = UI_GATE.lock().unwrap_or_else(|p| p.into_inner());
        gate.paused = false;
        gate.pending.clear();
    }
    begin_ui_transition(w);
}

pub(crate) fn flush_ui_transition(w: Weak<App>) {
    let pending: Vec<PendingUiUpdate> = {
        let mut gate = UI_GATE.lock().unwrap_or_else(|p| p.into_inner());
        if gate.paused {
            return;
        }
        if gate.until.is_some_and(|until| Instant::now() < until) {
            // 期间又翻了一页：等最新那次定时器来收尾
            return;
        }
        gate.until = None;
        std::mem::take(&mut gate.pending)
    };
    w.upgrade_in_event_loop(move |ui| {
        for update in pending {
            update(&ui);
        }
        // 动画期间跳过的 1s tick 在这里补一拍，时钟/TPS 曲线立即追上
        if ui.global::<Ui>().get_screen_on() {
            tick_now(&ui);
        }
    })
    .ok();
}

pub(crate) static TPS_WIN: Mutex<VecDeque<f32>> = Mutex::new(VecDeque::new());
pub(crate) static TPS_STREAMS: AtomicI32 = AtomicI32::new(0);
pub(crate) static TPS_SEQ: AtomicU64 = AtomicU64::new(0);
pub(crate) static TPS_SEQ_DONE: AtomicU64 = AtomicU64::new(0);

/// 初始化面板日志（`RUST_LOG` 可覆盖，默认 info，输出到 stderr / journald）。
pub(crate) fn init_logging() {
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .with_ansi(false)
        .with_writer(std::io::stderr)
        .try_init();
}

/// 面板统一日志入口：业务消息经 `tracing` 输出。
pub(crate) fn tracing_or_log(msg: &str) {
    tracing::info!(target: "panel", "{msg}");
}

/// 启动一个命名后台线程；创建失败时记录错误并返回 `false`，调用方不再 panic。
pub(crate) fn spawn_named<F>(name: &'static str, f: F) -> bool
where
    F: FnOnce() + Send + 'static,
{
    match std::thread::Builder::new().name(name.into()).spawn(f) {
        Ok(_) => true,
        Err(e) => {
            tracing::error!(target: "panel", "线程 {name} 启动失败：{e}");
            false
        }
    }
}

/// 原地复用已有 VecModel：逐行 diff，只对真正变化的行发 row_changed，尾部按需增删。
/// 旧实现每次轮询都新建 ModelRc，Slint 会把整列 Repeater 行销毁重建——列表会闪、
/// 滚动位置丢、柱状图每根柱也重新创建（导致高度过渡动画不生效）。只更新变化行后，
/// 列表文字刷新无闪烁，柱/条的 animate 也建在持久的行元素上。
pub(crate) fn sync_model<T: Clone + PartialEq + 'static>(current: ModelRc<T>, rows: Vec<T>) -> ModelRc<T> {
    let Some(existing) = current.as_any().downcast_ref::<VecModel<T>>() else {
        return ModelRc::new(VecModel::from(rows));
    };
    let old_len = existing.row_count();
    let new_len = rows.len();
    for (i, row) in rows.into_iter().enumerate() {
        if i < old_len {
            if existing.row_data(i).as_ref() != Some(&row) {
                existing.set_row_data(i, row);
            }
        } else {
            existing.push(row);
        }
    }
    for i in (new_len..old_len).rev() {
        existing.remove(i);
    }
    current
}

/// 读背光 DPMS 状态（msm 把 bl_power=4 当熄屏）；读失败视为亮屏（fail-open）。
pub(crate) fn read_screen_on() -> bool {
    std::fs::read_to_string("/sys/class/backlight/ae94000.dsi.0/bl_power").map(|s| s.trim() != "4").unwrap_or(true)
}

/// 熄屏降负载监视：poll bl_power（灭 1s / 亮 3s），连续 2 次读到新状态才切换。
/// 亮屏瞬间：同步 Ui.screen-on → 立即补一轮时钟 tick → 置刷新请求，
/// sys-poll / token-poll 下一轮（≤2s / ≤5s）全量恢复。
pub(crate) fn spawn_screen_watch(w: Weak<App>) {
    spawn_named("screen-watch", move || {
        let mut cur = read_screen_on();
        let mut pending = cur;
        let mut hits = 0u32;
        SCREEN_ON.store(cur, Ordering::Relaxed);
        loop {
            let now_on = read_screen_on();
            if now_on != pending {
                pending = now_on;
                hits = 0;
            }
            hits += 1;
            if hits >= 2 && now_on != cur {
                cur = now_on;
                SCREEN_ON.store(cur, Ordering::Relaxed);
                tracing_or_log(if cur {
                    "亮屏：恢复 tick/轮询，立即补一轮刷新"
                } else {
                    "熄屏：停 tick 与轮询（screen-watch 1s 巡检）"
                });
                let on = cur;
                let _ = w.upgrade_in_event_loop(move |ui| {
                    ui.global::<Ui>().set_screen_on(on);
                    if !on {
                        // 熄屏时收起功能抽屉与设置 App，亮屏后回到主界面
                        let launcher = ui.global::<Launcher>();
                        if launcher.get_visible() {
                            launcher.set_visible(false);
                        }
                        if ui.global::<SettingsApp>().get_visible() {
                            settings_app::force_close(&ui);
                        }
                        if ui.global::<Terminal>().get_visible() {
                            terminal::force_close(&ui);
                        }
                        if ui.global::<crate::FilesApp>().get_visible() {
                            crate::files::force_close(&ui);
                        }
                    }
                    if on {
                        tick_now(&ui);
                    }
                });
                if on {
                    REFRESH_REQUESTED.store(true, Ordering::Relaxed);
                }
            }
            std::thread::sleep(Duration::from_secs(if cur { 3 } else { 1 }));
        }
    });
}

//! device-monitor 物理屏面板（Slint + Skia Vulkan GPU 渲染）。
//!
//! 与旧 `--screen`（CPU 软绘 DRM 直绘）的关系：本进程是**独立面板**，
//! 通过本机 REST API（device-monitor-server :3000）与 XTokenHub（:9192）取数，
//! 用 Slint linuxkms 后端直驱 DRM，GPU 合成，支持触摸翻页/切主题。
//!
//! 运行（设备）：`SLINT_SCALE_FACTOR=2 SLINT_KMS_ROTATION=90 device-monitor-panel`
//! （环境变量缺省时代码内补默认值）。预览（macOS）：`cargo run -p device-monitor-panel -- --demo`。
//!
//! 数据节奏：
//! - overview 2s（含 CPU/内存历史、网速差分、电池）
//! - hardware 4s（GPU/充电/亮度/熄屏检测）、process 4s、disk+wifi 10s、services+alerts 30s
//! - XTokenHub REST 15s + WS 长连接（2Hz 吞吐、request.completed、stats.updated 限频刷新）
//! - 天气 curl 15min、世界时钟子进程 30s 缓存、秒级时钟 1s

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use chrono::{Datelike, Local, NaiveDate, TimeZone, Timelike};
use serde_json::{Value, json};
use slint::{Model, ModelRc, VecModel, Weak};

slint::include_modules!();

mod vpn;
mod wifi;

// ── 与页面约定固定的几何常量（改 .slint 必须同步）──
/// 吞吐面积图盒子（page-token.slint 横屏 A 舱实时吞吐）
const TPS_W: f32 = 352.0;
const TPS_H: f32 = 80.0;
/// 竖屏版图表盒（508 = 540 屏 - 2×16 边距），横竖两版同时生成
const TPS_W_P: f32 = 508.0;
/// 竖屏吞吐图高度（横版 72，竖版给到 80）
const TPS_H_P: f32 = 80.0;
/// 竖屏半宽卡（旧版残留，保留数据字段以兼容）
const TPS_W_S: f32 = 223.0;
/// 7 天趋势面积图盒子（横屏质量指标）
const TREND_W: f32 = 374.0;
const TREND_H: f32 = 48.0;
const TREND_W_P: f32 = 508.0;
/// 等化器柱数（CPU/内存历史，2s 采样 → 约 2 分钟窗口）
const HIST_BARS: usize = 60;
/// 吞吐滑窗点数（WS 2Hz → 约 30 秒）
const TPS_POINTS: usize = 60;

pub(crate) const BASE: &str = "http://127.0.0.1:3000/api";
const XTB: &str = "http://127.0.0.1:9192/api/v1";
const XTB_WS: &str = "ws://127.0.0.1:9192/api/v1/ws";

/// macOS 预览（苹方）的垂直居中补偿；设备值见 theme.slint
const MACOS_TEXT_NUDGE: f32 = 0.25;

/// 西安坐标（与旧 screen/clock.rs 一致）
const LAT: f64 = 34.3416;
const LON: f64 = 108.9398;
const SUN_H0_DEG: f64 = -0.833;

static REFRESH_REQUESTED: AtomicBool = AtomicBool::new(false);

/// 熄屏降负载：屏幕状态镜像（bl_power 事实源，true=亮）。
/// 由 screen-watch 线程维护；tick / 轮询线程据此短路，熄屏期间零重绘零拉取。
static SCREEN_ON: AtomicBool = AtomicBool::new(true);

// ── 翻页动画期间的 UI 更新闸门 ────────────────────────────────────────────
// Skia/wgpu（linuxkms）每次重绘都是整屏重画：后台 1Hz tick / 2s sys-poll / 15s token
// 轮询 / WS 事件如果撞上 520ms 的翻页动画，这一帧就超过 16.7ms，丢掉 vsync 造成卡顿。
// 动画期间所有后台 UI 更新只入队，动画结束后统一跑一遍（同一事件循环拍里合并成一次重绘）。
const UI_TRANSITION_HOLD: Duration = Duration::from_millis(560);

type PendingUiUpdate = Box<dyn FnOnce(&App) + Send + 'static>;

struct UiGate {
    until: Option<Instant>,
    pending: Vec<PendingUiUpdate>,
}

static UI_GATE: Mutex<UiGate> = Mutex::new(UiGate { until: None, pending: Vec::new() });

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
            if gate.until.is_some_and(|until| Instant::now() < until) {
                gate.pending.push(Box::new(func));
                return Ok(());
            }
        }
        self.upgrade_in_event_loop(move |ui| func(&ui))
    }
}

fn ui_transition_active() -> bool {
    let gate = UI_GATE.lock().unwrap_or_else(|p| p.into_inner());
    gate.until.is_some_and(|until| Instant::now() < until)
}

fn begin_ui_transition(w: &Weak<App>) {
    {
        let mut gate = UI_GATE.lock().unwrap_or_else(|p| p.into_inner());
        gate.until = Some(Instant::now() + UI_TRANSITION_HOLD);
    }
    let w = w.clone();
    slint::Timer::single_shot(UI_TRANSITION_HOLD + Duration::from_millis(20), move || {
        flush_ui_transition(w);
    });
}

fn flush_ui_transition(w: Weak<App>) {
    let pending: Vec<PendingUiUpdate> = {
        let mut gate = UI_GATE.lock().unwrap_or_else(|p| p.into_inner());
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

/// 亮度下限（%）：2% ≈ 41/2047，仍可见；再低在强光下等于黑屏，且触摸再也调不回来。
const MIN_BRIGHTNESS: u32 = device_monitor_settings::MIN_BRIGHTNESS;

// TPS 流限频：网关每 500ms 推一条 stats.throughput（2Hz），逐条刷 UI 会让
// Slint 渲染循环停不下来（每条消息 = 一次全屏重绘）。样本照常进滑窗，
// UI 落刷搭 1s 时钟 tick 的车（无新样本时完全不碰 UI，不产生渲染）。
static TPS_WIN: Mutex<VecDeque<f32>> = Mutex::new(VecDeque::new());
static TPS_STREAMS: AtomicI32 = AtomicI32::new(0);
static TPS_SEQ: AtomicU64 = AtomicU64::new(0);
static TPS_SEQ_DONE: AtomicU64 = AtomicU64::new(0);

// ── 横竖屏切换黑屏优化（B 档）────────────────────────────────────────────
/// 面板退出前预写目标方向的触摸矩阵 udev 规则并立即注入（复刻启动器
/// sync_touch_matrix 的规则内容；若字节不一致启动器会自行重写，只是退回慢路径）。
/// 异步执行、不阻塞退出：把 udev reload/trigger/settle（1~13 秒）挪出切换关键路径。
fn preset_touch_matrix(portrait: bool, flip: bool) {
    let rotate =
        device_monitor_settings::effective_kms_rotation(&device_monitor_settings::global().rotation(), portrait, flip);
    let m = match rotate {
        0 => "1 0 0 0 1 0",
        180 => "-1 0 1 0 -1 1",
        270 => "0 -1 1 1 0 0",
        _ => "0 1 0 -1 0 1",
    };
    let want = format!(
        "# stmfts 触摸校准矩阵 —— 由 device-monitor-launcher.sh 随屏幕朝向自动维护（矩阵行勿手改）\n\
         # rot90 = 0 1 0 -1 0 1（基准，2026-09-27 实测）；rot270 = 0 -1 1 1 0 0（180° 对偶）\n\
         # rot0 = 1 0 0 0 1 0（竖屏原生）；rot180 = -1 0 1 0 -1 1（竖屏倒置）\n\
         # 六元组 = a b c / d e f：x'=a*x+b*y+c，y'=d*x+e*y+f（libinput 行主序，勿想当然写单位阵）\n\
         ACTION==\"add|change\", KERNEL==\"event*\", ATTRS{{name}}==\"stmfts\", ENV{{LIBINPUT_CALIBRATION_MATRIX}}=\"{m}\"\n"
    );
    // 面板退出前预写规则 + reload/trigger/settle + 轮询验证属性已进 udev 库
    //（至多 12×0.3s≈4s），让启动器的属性存在性检查首查即过——整段 udev
    // 同步（实测 1~13 秒）从切换关键路径挪出。printf 走 $1/$2 占位避开引号地狱。
    let script = "printf '%s' \"$1\" > /etc/udev/rules.d/70-stmfts-rotation.rules && \\\n\
         udevadm control --reload-rules && \\\n\
         udevadm trigger --action=change --subsystem-match=input && \\\n\
         udevadm settle --timeout=5\n\
         i=0\n\
         while [ $i -lt 12 ]; do\n\
           ev=''\n\
           for p in /sys/class/input/event*; do\n\
             [ \"$(cat \"$p/device/name\" 2>/dev/null)\" = stmfts ] && ev=$p && break\n\
           done\n\
           [ -n \"$ev\" ] && udevadm info \"$ev\" 2>/dev/null | grep -q \"$2\" && break\n\
           [ -n \"$ev\" ] && udevadm trigger --action=change \"$ev\" >/dev/null 2>&1\n\
           i=$((i+1))\n\
           sleep 0.3\n\
         done";
    let _ = std::process::Command::new("sh")
        .arg("-c")
        .arg(script)
        .arg("preset-touch-matrix")
        .arg(&want)
        .arg(format!("LIBINPUT_CALIBRATION_MATRIX={m}"))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

/// 退出前拉起过渡 splash（同目录二进制）：它在本进程退出瞬间抢到 DRM master，
/// 把灰色过渡画面上屏，等新面板打印交接信号后 DropMaster 让位。拉不起来就
/// 静默降级为原来的纯黑切换。
fn spawn_transition_splash() {
    let Ok(exe) = std::env::current_exe() else { return };
    let Some(dir) = exe.parent() else { return };
    let splash = dir.join("device-monitor-panel-splash");
    if !splash.exists() {
        return;
    }
    let logf = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("splash.log"));
    let mut cmd = std::process::Command::new(&splash);
    cmd.stdin(std::process::Stdio::null());
    if let Ok(f) = &logf {
        if let Ok(out) = f.try_clone() {
            cmd.stdout(out);
        }
        if let Ok(err) = f.try_clone() {
            cmd.stderr(err);
        }
    }
    let _ = cmd.spawn();
}

/// 启动时与 splash 握手：启动器（上一切换轮的 splash 仍在）等本函数打印
/// TOKEN 后 DropMaster，这里再等 /tmp/panel-splash.gone 落地才继续 ——
/// 保证后端打开 card0 时无主可自动获主，灰色过渡帧无缝续到新面板首帧。
/// 无 splash（冷启动/调试直跑）时 pidfile 不存在，零开销直接返回。
fn wait_for_splash_handoff() {
    use std::path::Path;
    let pidf = Path::new("/tmp/panel-splash.pid");
    if !pidf.exists() {
        return;
    }
    eprintln!("[panel] splash handoff wait");
    let gone = Path::new("/tmp/panel-splash.gone");
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(5) {
        if gone.exists() {
            eprintln!("[panel] splash 已 DropMaster，继续启动");
            return;
        }
        let dead = std::fs::read_to_string(pidf)
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .map(|pid| !Path::new(&format!("/proc/{pid}")).exists())
            .unwrap_or(true);
        if dead {
            eprintln!("[panel] splash 已退出（回退模式），继续启动");
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    eprintln!("[panel] splash 交接超时，继续启动");
}

fn main() {
    // 设置库：服务端通常已经创建并迁移过；面板也自带一次初始化，保证
    // 服务端未就绪时首帧仍有默认值（失败时 global() 回落内存库，只影响持久化）。
    if let Err(e) = device_monitor_settings::init(&device_monitor_settings::db_path()) {
        eprintln!("[panel] 设置库初始化失败，使用内存默认值（不持久化）：{e}");
    }

    // linuxkms 后端在初始化时读环境变量；edition 2024 中 set_var 是 unsafe，
    // 此处尚无其他线程，设置是安全的。
    #[cfg(not(target_os = "macos"))]
    unsafe {
        // LinuxKMS 只编入 Skia Vulkan 渲染器（GLES/femtovg 已移除）
        std::env::set_var("SLINT_BACKEND", "linuxkms-skia-vulkan");
        if std::env::var_os("SLINT_SCALE_FACTOR").is_none() {
            std::env::set_var("SLINT_SCALE_FACTOR", "2");
        }
        if std::env::var_os("SLINT_KMS_ROTATION").is_none() {
            std::env::set_var("SLINT_KMS_ROTATION", "90");
        }
    }

    let demo = std::env::args().any(|a| a == "--demo");
    let page_arg = std::env::args()
        .position(|a| a == "--page")
        .and_then(|i| std::env::args().nth(i + 1))
        .and_then(|v| v.parse::<i32>().ok())
        .unwrap_or(0);

    // ── 屏幕方向（进程常量；切换 = 设置页写 settings 后退出、启动器重拉）──
    // 优先级：PANEL_MODE env（调试）> settings 表 display.orientation > 横屏。
    // 竖屏时按横屏朝向推导 KMS 旋转（90→0 / 270→180），保持「哪边朝上」的用户习惯不变。
    let stored = device_monitor_settings::global();
    let mode = std::env::var("PANEL_MODE")
        .ok()
        .filter(|m| m == "portrait" || m == "landscape")
        .unwrap_or_else(|| stored.orientation());
    let portrait = mode == "portrait";
    // 屏幕反转：settings 表 display.flip = 1 → 当前朝向再翻 180°（与启动器同一套算法）
    let flip = stored.flip();
    {
        // 后端在 app.run() 时才读该 env，此处覆盖启动器给的值（同一套设置同一套算法，结果一致）
        let rot = device_monitor_settings::effective_kms_rotation(&stored.rotation(), portrait, flip);
        unsafe { std::env::set_var("SLINT_KMS_ROTATION", rot.to_string()) };
        if portrait {
            eprintln!("[panel] 竖屏模式（SLINT_KMS_ROTATION={rot}，来源 {mode}）");
        }
        if flip {
            eprintln!("[panel] 屏幕反转开启（SLINT_KMS_ROTATION={rot}）");
        }
    }

    // splash 交接（无 splash 时零开销）：必须在 App::new/后端打开 card0 之前
    wait_for_splash_handoff();

    let app = App::new().expect("无法创建 Slint 组件（检查字体/后端依赖）");
    let weak = app.as_weak();
    app.global::<Ui>().set_portrait(portrait);
    app.global::<Ui>().set_flip(flip);
    app.global::<Ui>().set_panel_version(env!("CARGO_PKG_VERSION").into());

    // 字体与文字垂直居中补偿：.slint 里的默认值即设备值（Noto Sans CJK SC）；
    // macOS 预览字体不同（苹方），行盒度量随之不同，这里按苹方重新校准。
    // PANEL_FONT_BODY / PANEL_FONT_MONO / PANEL_TEXT_NUDGE 可现场覆盖，便于逐像素校准。
    {
        let theme = app.global::<Theme>();
        if cfg!(target_os = "macos") {
            theme.set_font_body("PingFang SC".into());
            theme.set_font_mono("Menlo".into());
            theme.set_text_nudge(MACOS_TEXT_NUDGE);
        }
        if let Ok(v) = std::env::var("PANEL_FONT_BODY") {
            theme.set_font_body(v.into());
        }
        if let Ok(v) = std::env::var("PANEL_FONT_MONO") {
            theme.set_font_mono(v.into());
        }
        if let Some(px) = std::env::var("PANEL_TEXT_NUDGE").ok().and_then(|v| v.parse::<f32>().ok()) {
            theme.set_text_nudge(px);
        }
    }

    // 主题持久化（settings 表 display.theme）
    let dark = device_monitor_settings::global().theme_is_dark();
    app.global::<Theme>().set_dark(dark);
    app.global::<Ui>().set_page(page_arg.clamp(0, 3));
    {
        let w = weak.clone();
        app.global::<Ui>().on_toggle_theme(move || {
            let Some(ui) = w.upgrade() else { return };
            let theme = ui.global::<Theme>();
            let dark = !theme.get_dark();
            theme.set_dark(dark);
            let _ = device_monitor_settings::global().set_theme_dark(dark);
        });
    }
    // 翻页动画开始：动画（520ms）期间挂起后台 UI 更新，结束后一次性补最新数据。
    {
        let w = weak.clone();
        app.global::<Ui>().on_page_changed(move || {
            if let Some(ui) = w.upgrade() {
                tracing_or_log(&format!("翻页 → {}", ui.global::<Ui>().get_page()));
            }
            begin_ui_transition(&w);
        });
    }

    // 设置页手动选方向：设备上写 settings 后退出（启动器 ≤5s 按新方向重拉，KMS 旋转
    // 与触摸矩阵由启动器联动）；macOS 预览无 DRM/触摸牵挂，直接热切换布局便于预览。
    {
        let w = weak.clone();
        app.global::<Ui>().on_set_orientation(move |p: bool| {
            if demo {
                if let Some(ui) = w.upgrade() {
                    ui.global::<Ui>().set_portrait(p);
                }
                return;
            }
            if p == portrait {
                return;
            }
            let m = if p { "portrait" } else { "landscape" };
            let _ = device_monitor_settings::global().set_orientation(m);
            tracing_or_log(&format!("设置页手动切换方向 → {m}，退出由启动器按新方向拉起"));
            // ── B 档：先把目标方向的触摸矩阵预写好（异步），再拉起过渡 splash，
            //    然后才退出 —— splash 会在本进程退出瞬间接住 DRM 显示灰色画面。──
            spawn_transition_splash();
            preset_touch_matrix(p, flip);
            std::process::exit(0);
        });
    }

    // 设置页屏幕反转：写 settings 后退出（启动器按 90↔270 / 0↔180 重拉，
    // KMS 旋转与触摸矩阵都会跟着翻 180°）；demo 预览无 DRM，仅热切换状态便于看 UI。
    {
        let w = weak.clone();
        app.global::<Ui>().on_set_flip(move |f: bool| {
            if demo {
                if let Some(ui) = w.upgrade() {
                    ui.global::<Ui>().set_flip(f);
                }
                return;
            }
            if f == flip {
                return;
            }
            let _ = device_monitor_settings::global().set_flip(f);
            tracing_or_log(&format!("设置页切换屏幕反转 → {f}，退出由启动器按新方向拉起"));
            spawn_transition_splash();
            preset_touch_matrix(portrait, f);
            std::process::exit(0);
        });
    }

    // 设置页亮度滑块：拖动期间只改 UI（滑块立即跟手），数值交给 brightness 线程
    // 归并后 POST；demo 预览没有 API，不建线程也不落盘。
    {
        let tx = if demo { None } else { Some(spawn_brightness_worker()) };
        // 亮度记忆：背光驱动重启后回到默认值，把上次下发成功的值补回去；
        // 同时用它当滑块初值，免得启动后到 4s 轮询首次回填之间有 2 秒占位值。
        let saved = device_monitor_settings::global().brightness();
        if let (Some(tx), Some(v)) = (&tx, saved) {
            let _ = tx.send(v);
        }
        if let Some(v) = saved {
            let ui = app.global::<Ui>();
            ui.set_brightness(v as f32);
            ui.set_brightness_text(format!("{v}%").into());
        }
        let w = weak.clone();
        app.global::<Ui>().on_set_brightness(move |p: f32| {
            let pct = p.clamp(MIN_BRIGHTNESS as f32, 100.0);
            if let Some(ui) = w.upgrade() {
                let ui = ui.global::<Ui>();
                // 回写一次：把下限钳位反映到滑块位置（拖到 1% 会弹回 2%）
                ui.set_brightness(pct);
                ui.set_brightness_text(format!("{}%", pct.round() as u32).into());
            }
            if let Some(tx) = &tx {
                let _ = tx.send(pct.round() as u32);
            }
        });
    }

    // 设置页蓝牙开关：工作线程下发，按钮切「切换中…」防重复提交；
    // 成功后重新拉一次 /network/bluetooth 回填真实状态，失败把错误显示在卡片脚注。
    {
        let w = weak.clone();
        app.global::<Ui>().on_set_bluetooth(move |enabled: bool| {
            let Some(ui) = w.upgrade() else { return };
            {
                let sys = ui.global::<Sys>();
                if sys.get_bt_busy() {
                    return;
                }
                sys.set_bt_busy(true);
                sys.set_bt_error("".into());
            }
            let w = w.clone();
            std::thread::spawn(move || {
                if demo {
                    // 演示：API 不存在，本地翻转供预览
                    std::thread::sleep(Duration::from_millis(350));
                    w.ui_in_event_loop(move |ui| {
                        let sys = ui.global::<Sys>();
                        sys.set_bt_on(enabled);
                        sys.set_bt_busy(false);
                        sys.set_bt(if enabled { "蓝牙 开（演示）" } else { "蓝牙 关（演示）" }.into());
                    })
                    .ok();
                    return;
                }
                match post_bluetooth(enabled) {
                    Ok(()) => {
                        if let Ok(v) = fetch_json(&format!("{BASE}/network/bluetooth")) {
                            apply_bluetooth(&w, &v);
                        }
                        w.ui_in_event_loop(move |ui| {
                            let sys = ui.global::<Sys>();
                            sys.set_bt_on(enabled);
                            sys.set_bt_busy(false);
                        })
                        .ok();
                    }
                    Err(e) => {
                        tracing_or_log(&format!("蓝牙切换失败：{e}"));
                        w.ui_in_event_loop(move |ui| {
                            let sys = ui.global::<Sys>();
                            sys.set_bt_busy(false);
                            sys.set_bt_error(e.into());
                        })
                        .ok();
                    }
                }
            });
        });
    }

    // 设置页 GPS 开关：与蓝牙同款交互——工作线程下发，按钮切「切换中…」防重复提交；
    // 成功后重新拉一次 /network/gps 回填真实状态，失败把错误显示在卡片脚注。
    {
        let w = weak.clone();
        app.global::<Ui>().on_set_gps(move |enabled: bool| {
            let Some(ui) = w.upgrade() else { return };
            {
                let sys = ui.global::<Sys>();
                if sys.get_gps_busy() {
                    return;
                }
                sys.set_gps_busy(true);
                sys.set_gps_error("".into());
            }
            let w = w.clone();
            std::thread::spawn(move || {
                if demo {
                    // 演示：API 不存在，本地翻转供预览
                    std::thread::sleep(Duration::from_millis(350));
                    w.ui_in_event_loop(move |ui| {
                        let sys = ui.global::<Sys>();
                        sys.set_gps_on(enabled);
                        sys.set_gps_busy(false);
                        sys.set_gps_fix(if enabled { "搜星中" } else { "" }.into());
                    })
                    .ok();
                    return;
                }
                match post_gps(enabled) {
                    Ok(()) => {
                        if let Ok(v) = fetch_json(&format!("{BASE}/network/gps")) {
                            apply_gps(&w, &v);
                        }
                        w.ui_in_event_loop(move |ui| {
                            let sys = ui.global::<Sys>();
                            sys.set_gps_on(enabled);
                            sys.set_gps_busy(false);
                        })
                        .ok();
                    }
                    Err(e) => {
                        tracing_or_log(&format!("GPS 切换失败：{e}"));
                        w.ui_in_event_loop(move |ui| {
                            let sys = ui.global::<Sys>();
                            sys.set_gps_busy(false);
                            sys.set_gps_error(e.into());
                        })
                        .ok();
                    }
                }
            });
        });
    }

    // 设置页电源按钮：确认层点「确认」后才走到这里。
    // HTTP 放到工作线程，避免请求超时把 UI 卡住；失败时保留确认层并显示错误。
    {
        let w = weak.clone();
        app.global::<Ui>().on_power_confirm(move |action: slint::SharedString| {
            let action = action.to_string();
            if action != "reboot" && action != "poweroff" {
                return;
            }
            tracing_or_log(&format!("设置页电源操作确认 → {action}"));
            let w = w.clone();
            std::thread::spawn(move || {
                if let Err(e) = post_power(&action) {
                    tracing_or_log(&format!("电源操作 {action} 下发失败：{e}"));
                    w.ui_in_event_loop(move |ui| {
                        let ui = ui.global::<Ui>();
                        ui.set_power_busy(false);
                        ui.set_power_error(e.into());
                    })
                    .ok();
                }
            });
        });
    }

    // 秒级时钟 + 时间进度 + 日出相位 + 世界时钟（子进程 30s 缓存）
    let timer = slint::Timer::default();
    {
        let w = weak.clone();
        timer.start(slint::TimerMode::Repeated, Duration::from_secs(1), move || {
            tick_clock(&w);
        });
    }

    // 设置页 WiFi 操作页：扫描/连接/密码键盘（demo 下用合成列表）
    wifi::init(&app, weak.clone(), demo);
    // 预览辅助：`--demo --wifi` 直接打开 WiFi 覆盖层（真机上无效果）
    if demo && std::env::args().any(|a| a == "--wifi") {
        app.global::<Wifi>().invoke_open_wifi();
    }

    // VPN 行 → 代理节点弹窗：运行模式 + 节点列表（demo 下用合成列表）
    vpn::init(&app, weak.clone(), demo);
    // 预览辅助：`--demo --vpn` 直接打开代理弹窗（真机上无效果）
    if demo && std::env::args().any(|a| a == "--vpn") {
        app.global::<Vpn>().invoke_open_vpn();
    }

    if demo {
        spawn_demo(weak.clone());
    } else {
        spawn_screen_watch(weak.clone());
        spawn_system_poller(weak.clone());
        spawn_token_poller(weak.clone());
        spawn_token_ws(weak.clone());
        spawn_weather_feed(weak.clone());
    }

    // 启动即拉一次刷新间隔设置（仅用于展示）
    {
        let w = weak.clone();
        std::thread::spawn(move || {
            if let Ok(v) = fetch_json(&format!("{BASE}/system/refresh")) {
                let secs = jf(&v, "refresh_secs") as i32;
                w.ui_in_event_loop(move |ui| {
                    ui.global::<Sys>().set_refresh_secs(secs);
                })
                .ok();
            }
        });
    }

    app.run().unwrap();
}

// ────────────────────────── JSON 小工具 ──────────────────────────

fn jf(v: &Value, k: &str) -> f64 {
    v.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0)
}
fn ji(v: &Value, k: &str) -> i64 {
    v.get(k).and_then(|x| x.as_i64()).unwrap_or(0)
}
fn js(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}
fn jb(v: &Value, k: &str) -> bool {
    v.get(k).and_then(|x| x.as_bool()).unwrap_or(false)
}

/// 统一响应包装 `{code, data}`；XTokenHub 与 device-monitor 同构。
fn fetch_json(url: &str) -> Result<Value, String> {
    fetch_json_timeout(url, Duration::from_secs(4))
}

/// 同上，但允许调用方指定超时（WiFi 扫描 ~3s、连接最长 45s，4s 默认值不够）。
pub(crate) fn fetch_json_timeout(url: &str, timeout: Duration) -> Result<Value, String> {
    let resp = ureq::get(url).timeout(timeout).call().map_err(|e| format!("{url}: {e}"))?;
    let text = resp.into_string().map_err(|e| format!("读取 {url}: {e}"))?;
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("解析 {url}: {e}"))?;
    if v.get("code").and_then(|c| c.as_i64()).unwrap_or(-1) != 0 {
        return Err(format!("{url} code!=0"));
    }
    Ok(v.get("data").cloned().unwrap_or(Value::Null))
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

/// 下发电源动作：POST /api/system/power。
/// 服务端延迟 1.5s 再执行 systemctl，保证 HTTP 响应能先回到面板，
/// 让确认层有时间切到「正在重启/关机…」。
fn post_power(action: &str) -> Result<(), String> {
    let url = format!("{BASE}/system/power");
    let body = format!("{{\"action\":\"{action}\"}}");
    let resp = ureq::post(&url)
        .timeout(Duration::from_secs(4))
        .set("Content-Type", "application/json")
        .send_string(&body)
        .map_err(|e| format!("{url}: {e}"))?;
    let text = resp.into_string().map_err(|e| format!("读取 {url}: {e}"))?;
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("解析 {url}: {e}"))?;
    if v.get("code").and_then(|c| c.as_i64()).unwrap_or(-1) != 0 {
        let msg = v.get("error").and_then(|e| e.as_str()).unwrap_or(&text);
        return Err(msg.to_string());
    }
    Ok(())
}

/// 下发蓝牙开关：POST /api/network/bluetooth。
/// 服务端优先 BlueZ，未接管 hci0 时自动退回 hciconfig + rfkill。
fn post_bluetooth(enabled: bool) -> Result<(), String> {
    let url = format!("{BASE}/network/bluetooth");
    let body = format!("{{\"enabled\":{enabled}}}");
    let resp = ureq::post(&url)
        .timeout(Duration::from_secs(15))
        .set("Content-Type", "application/json")
        .send_string(&body)
        .map_err(|e| format!("{url}: {e}"))?;
    let text = resp.into_string().map_err(|e| format!("读取 {url}: {e}"))?;
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("解析 {url}: {e}"))?;
    if v.get("code").and_then(|c| c.as_i64()).unwrap_or(-1) != 0 {
        let msg = v.get("error").and_then(|e| e.as_str()).unwrap_or(&text);
        return Err(msg.to_string());
    }
    Ok(())
}

/// 下发 GPS 开关：POST /api/network/gps。
/// 服务端执行 `perseus-gps on|off`（lhd → glgps → gpsd 整套栈），启动约 2s，
/// 超时给到 25s；关闭时服务端顺带取消开机自启。
fn post_gps(enabled: bool) -> Result<(), String> {
    let url = format!("{BASE}/network/gps");
    let body = format!("{{\"enabled\":{enabled}}}");
    let resp = ureq::post(&url)
        .timeout(Duration::from_secs(25))
        .set("Content-Type", "application/json")
        .send_string(&body)
        .map_err(|e| format!("{url}: {e}"))?;
    let text = resp.into_string().map_err(|e| format!("读取 {url}: {e}"))?;
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("解析 {url}: {e}"))?;
    if v.get("code").and_then(|c| c.as_i64()).unwrap_or(-1) != 0 {
        let msg = v.get("error").and_then(|e| e.as_str()).unwrap_or(&text);
        return Err(msg.to_string());
    }
    Ok(())
}

/// 下发亮度：POST /api/hardware/brightness，服务端换算成背光节点的绝对值写入。
/// 沿用 fetch_json 的 `{code,data}` 信封校验，失败把服务器原文带回来便于排障。
fn post_brightness(percent: u32) -> Result<(), String> {
    let url = format!("{BASE}/hardware/brightness");
    let body = format!("{{\"percent\":{}}}", percent.clamp(MIN_BRIGHTNESS, 100));
    let resp = ureq::post(&url)
        .timeout(Duration::from_secs(4))
        .set("Content-Type", "application/json")
        .send_string(&body)
        .map_err(|e| format!("{url}: {e}"))?;
    let text = resp.into_string().map_err(|e| format!("读取 {url}: {e}"))?;
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("解析 {url}: {e}"))?;
    if v.get("code").and_then(|c| c.as_i64()).unwrap_or(-1) != 0 {
        return Err(format!("{url} code!=0（{text}）"));
    }
    Ok(())
}

/// 亮度下发线程：滑块拖动期间回调密集（每秒几十次），这里用 recv_timeout 归并——
/// 50ms 窗口内的连续值只发最后一个，且**最后一个值一定会发**（不是丢尾值的节流），
/// 下发成功才写入 settings 表，避免拖动过程反复写 flash。
fn spawn_brightness_worker() -> std::sync::mpsc::Sender<u32> {
    let (tx, rx) = std::sync::mpsc::channel::<u32>();
    std::thread::Builder::new()
        .name("brightness".into())
        .spawn(move || {
            while let Ok(first) = rx.recv() {
                let mut pct = first;
                while let Ok(v) = rx.recv_timeout(Duration::from_millis(50)) {
                    pct = v;
                }
                match post_brightness(pct) {
                    Ok(()) => {
                        let _ = device_monitor_settings::global().set_brightness(pct);
                        tracing_or_log(&format!("设置页亮度 → {pct}%"));
                    }
                    Err(e) => tracing_or_log(&format!("亮度 {pct}% 下发失败：{e}")),
                }
            }
        })
        .expect("brightness 线程启动失败");
    tx
}

// ────────────────────────── 格式化 ──────────────────────────

fn fmt_speed(bps: f64) -> String {
    let bps = bps.max(0.0);
    if bps >= 1_048_576.0 {
        format!("{:.1} MB/s", bps / 1_048_576.0)
    } else if bps >= 1024.0 {
        format!("{:.0} KB/s", bps / 1024.0)
    } else {
        format!("{:.0} B/s", bps)
    }
}

fn fmt_tokens(n: i64) -> String {
    let v = n as f64;
    if v >= 1e8 {
        format!("{:.2}亿", v / 1e8)
    } else if v >= 1e7 {
        format!("{:.0}万", v / 1e4)
    } else if v >= 1e4 {
        format!("{:.1}万", v / 1e4)
    } else {
        format!("{n}")
    }
}

fn fmt_mb(mb: i64) -> String {
    if mb >= 1024 { format!("{:.1} GB", mb as f64 / 1024.0) } else { format!("{mb} MB") }
}

fn fmt_uptime(secs: i64) -> String {
    let d = secs / 86400;
    let h = (secs % 86400) / 3600;
    let m = (secs % 3600) / 60;
    if d > 0 {
        format!("{d}天{h}时{m}分")
    } else if h > 0 {
        format!("{h}时{m}分")
    } else {
        format!("{m}分")
    }
}

/// 复用 TUI 已验证的代理名清洗：国旗 emoji → ISO 码、去变体选择符与「网址:」段。
pub(crate) fn clean_proxy(name: &str) -> String {
    let mut out = String::new();
    let mut chars = name.chars().peekable();
    while let Some(c) = chars.next() {
        if ('\u{1F1E6}'..='\u{1F1FF}').contains(&c) {
            if let Some(&n) = chars.peek()
                && ('\u{1F1E6}'..='\u{1F1FF}').contains(&n)
            {
                out.push(char::from_u32(c as u32 - 0x1F1E6 + 65).unwrap_or('?'));
                out.push(char::from_u32(n as u32 - 0x1F1E6 + 65).unwrap_or('?'));
                chars.next();
                continue;
            }
            continue;
        }
        if c == '\u{FE0F}' || c == '\u{200D}' {
            continue;
        }
        out.push(c);
    }
    // 订阅节点名常带「网址:xxx」推广尾巴，先整段摘掉，别挤占真正的节点名
    if let Some(pos) = out.find("网址:").or_else(|| out.find("网址：")) {
        let cut = out[pos..].find(' ').map(|e| pos + e).unwrap_or(out.len());
        out.replace_range(pos..cut, "");
    }
    if let Some(pos) = out.find("://") {
        let tail = &out[pos..];
        let cut = tail.find(' ').map(|e| pos + e).unwrap_or(out.len());
        out = format!("{}{}", out[..pos].trim_end(), &out[cut..]);
    }
    out.trim().to_string()
}

/// 面板 VPN 行的节点文案：`选择方式 · 节点名`。
///
/// 选择方式来自采集端对策略组的解析：手动选择 / 自动选择 / 故障转移 / 负载均衡。
/// 两者同名（如 direct 模式的「直连」）时只显示一次，避免「直连 · 直连」。
fn vpn_node_text(mihomo: &Value) -> String {
    if !jb(mihomo, "available") {
        return "未连接".to_string();
    }
    let mut name = clean_proxy(&js(mihomo, "active_proxy"));
    name = match name.as_str() {
        "DIRECT" => "直连".to_string(),
        "REJECT" => "拒绝".to_string(),
        _ => name,
    };
    let label = js(mihomo, "selection_label");
    if name.is_empty() {
        return if label.is_empty() { "--".to_string() } else { label };
    }
    if label.is_empty() || label == name {
        return name;
    }
    format!("{label} · {name}")
}

// ────────────────────────── 图形路径生成 ──────────────────────────

/// 折线 Path commands（值自动按 max 缩放到盒高，底部留 2px）。
fn polyline(vals: &[f32], w: f32, h: f32, col: &str) -> (String, String) {
    let n = vals.len();
    if n < 2 {
        return (String::new(), String::new());
    }
    let max = (vals.iter().cloned().fold(1.0f32, f32::max) * 1.15).max(1.0);
    let step = (w - 6.0) / (n - 1) as f32;
    let mut pts = String::new();
    for (i, v) in vals.iter().enumerate() {
        let x = 3.0 + i as f32 * step;
        let y = h - 2.0 - (v.max(0.0) / max).clamp(0.0, 1.0) * (h - 6.0);
        pts.push_str(&if i == 0 { format!("M {x:.1} {y:.1} ") } else { format!("L {x:.1} {y:.1} ") });
    }
    let line = pts.trim().to_string();
    let area = format!("{line} L {:.1} {:.1} L 3.0 {:.1} Z", w - 3.0, h - 1.0, h - 1.0);
    let _ = col;
    (line, area)
}

/// 环形仪表值弧（120x120 盒，圆心 60,60 半径 53，12 点起顺时针）。
fn ring_arc(pct: f64) -> String {
    let p = (pct / 100.0).clamp(0.0, 1.0);
    if p <= 0.004 {
        return String::new();
    }
    let full = p >= 0.996;
    let theta = if full { std::f64::consts::TAU - 0.02 } else { p * std::f64::consts::TAU };
    let x = 60.0 + 53.0 * theta.sin();
    let y = 60.0 - 53.0 * theta.cos();
    let large = if theta > std::f64::consts::PI { 1 } else { 0 };
    format!("M 60 7 A 53 53 0 {large} 1 {x:.2} {y:.2}")
}

// ────────────────────────── 时钟页 tick ──────────────────────────

struct SunState {
    rise: f64,
    set: f64,
    noon: f64,
    day_len: f64,
    tomorrow: Option<(f64, f64)>,
    from_api: bool,
    at: Instant,
}

static SUN: OnceLock<Mutex<Option<SunState>>> = OnceLock::new();
static WORLD: OnceLock<Mutex<WorldCache>> = OnceLock::new();

type CityRowSigned = (String, String, String, String); // (name, mark, offset, time)
type WorldCache = Option<(Instant, Vec<CityRowSigned>)>;

fn sun() -> &'static Mutex<Option<SunState>> {
    SUN.get_or_init(|| Mutex::new(None))
}
fn world() -> &'static Mutex<WorldCache> {
    WORLD.get_or_init(|| Mutex::new(None))
}

/// NOAA 简化太阳位置公式（移植自 screen/clock.rs，西安坐标）。
fn sun_times(date: NaiveDate) -> Option<(f64, f64)> {
    const DEG: f64 = std::f64::consts::PI / 180.0;
    let days = (date - NaiveDate::from_ymd_opt(2000, 1, 1)?).num_days() as f64;
    let n = days + 0.0008;
    let j_star = n - LON / 360.0;
    let m = (357.5291 + 0.985_600_28 * j_star).rem_euclid(360.0);
    let c = 1.9148 * (m * DEG).sin() + 0.0200 * (2.0 * m * DEG).sin() + 0.0003 * (3.0 * m * DEG).sin();
    let lambda = (m + c + 180.0 + 102.9372).rem_euclid(360.0);
    let j_transit = 2_451_545.0 + j_star + 0.0053 * (m * DEG).sin() - 0.0069 * (2.0 * lambda * DEG).sin();
    let sin_delta = (lambda * DEG).sin() * (23.44 * DEG).sin();
    let cos_delta = (1.0 - sin_delta * sin_delta).sqrt();
    let h0 = SUN_H0_DEG * DEG;
    let cos_omega = (h0.sin() - (LAT * DEG).sin() * sin_delta) / ((LAT * DEG).cos() * cos_delta);
    if !(-1.0..=1.0).contains(&cos_omega) {
        return None;
    }
    let omega = cos_omega.acos() / DEG;
    let tz = Local::now().offset().local_minus_utc() as f64 / 3600.0;
    let to_local = |j: f64| ((j + 0.5 + tz / 24.0).rem_euclid(1.0)) * 24.0;
    Some((to_local(j_transit - omega / 360.0), to_local(j_transit + omega / 360.0)))
}

fn solar_noon(date: NaiveDate) -> Option<f64> {
    sun_times(date).map(|_| {
        const DEG: f64 = std::f64::consts::PI / 180.0;
        let days = (date - NaiveDate::from_ymd_opt(2000, 1, 1).unwrap()).num_days() as f64;
        let n = days + 0.0008;
        let j_star = n - LON / 360.0;
        let m = (357.5291 + 0.985_600_28 * j_star).rem_euclid(360.0);
        let c = 1.9148 * (m * DEG).sin() + 0.0200 * (2.0 * m * DEG).sin() + 0.0003 * (3.0 * m * DEG).sin();
        let lambda = (m + c + 180.0 + 102.9372).rem_euclid(360.0);
        let j_transit = 2_451_545.0 + j_star + 0.0053 * (m * DEG).sin() - 0.0069 * (2.0 * lambda * DEG).sin();
        let tz = Local::now().offset().local_minus_utc() as f64 / 3600.0;
        ((j_transit + 0.5 + tz / 24.0).rem_euclid(1.0)) * 24.0
    })
}

fn hhmm(hours: f64) -> String {
    let h = hours.rem_euclid(24.0);
    let m = (h.fract() * 60.0).round() as i64;
    let h = h as i64 + m / 60;
    format!("{:02}:{:02}", h % 24, m % 60)
}

fn hm_span(hours: f64) -> String {
    let total = (hours * 60.0).round().max(0.0) as i64;
    format!("{}h{:02}m", total / 60, total % 60)
}

fn parse_hhmm(s: &str) -> Option<f64> {
    let (h, m) = s.split_once(':')?;
    Some(h.trim().parse::<f64>().ok()? + m.trim().parse::<f64>().ok()? / 60.0)
}

fn days_in_year(y: i32) -> i64 {
    if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 { 366 } else { 365 }
}

fn month_days(y: i32, m: u32) -> i64 {
    let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    (NaiveDate::from_ymd_opt(ny, nm, 1).unwrap() - NaiveDate::from_ymd_opt(y, m, 1).unwrap()).num_days()
}

fn short_span(secs: f64) -> String {
    let s = secs.max(0.0) as i64;
    if s >= 86400 {
        let d = s / 86400;
        let h = (s % 86400) / 3600;
        if h > 0 { format!("{d} 天 {h} 时") } else { format!("{d} 天") }
    } else {
        format!("{}h{:02}m", s / 3600, (s % 3600) / 60)
    }
}

fn tick_clock(w: &Weak<App>) {
    // 翻页动画期间挂起秒 tick（后台更新同样被 UI_GATE 挡住），动画结束统一补拍。
    if ui_transition_active() {
        return;
    }
    let Some(ui) = w.upgrade() else { return };
    // 熄屏降负载：跳过全部属性更新——没有变化 Slint 就不会重绘，
    // 秒级 timer 只剩一次空查询，GPU 归零。唤醒由 screen-watch 补 tick。
    if !ui.global::<Ui>().get_screen_on() {
        return;
    }
    tick_now(&ui);
}

/// tick 主体（亮屏路径）；熄屏唤醒瞬间由 screen-watch 在事件循环里直接调用。
fn tick_now(ui: &App) {
    let clk = ui.global::<Clk>();
    let now = Local::now();

    let hh = now.format("%H").to_string();
    let mm = now.format("%M").to_string();
    let ss = now.format("%S").to_string();
    clk.set_hh(hh.as_str().into());
    clk.set_mm(mm.as_str().into());
    clk.set_ss(ss.as_str().into());
    // 逐位数字：供 FlipClock 只翻动变化的那一位
    clk.set_hh1(hh.get(0..1).unwrap_or("-").into());
    clk.set_hh2(hh.get(1..2).unwrap_or("-").into());
    clk.set_mm1(mm.get(0..1).unwrap_or("-").into());
    clk.set_mm2(mm.get(1..2).unwrap_or("-").into());
    clk.set_ss1(ss.get(0..1).unwrap_or("-").into());
    clk.set_ss2(ss.get(1..2).unwrap_or("-").into());
    let sec = now.second();
    clk.set_sec_pct(sec as f32 / 60.0 * 100.0);
    clk.set_sec_str(format!("第 {sec} 秒 / 60").into());

    // 呼吸/脉冲相位：1Hz 步进（替代 iteration-count:-1 无限动画；后者令渲染循环不空闲）
    let secf = sec as f32;
    let breathe = |t: f32, period: f32| 0.5 - 0.5 * (std::f32::consts::TAU * t / period).cos();
    clk.set_glow_a(0.78 + 0.17 * breathe(secf, 10.4));
    clk.set_glow_b(0.40 + 0.12 * breathe(secf + 3.2, 12.8));
    clk.set_sun_halo(0.45 + 0.50 * breathe(secf, 2.0));
    ui.global::<Ui>().set_live_pulse(0.30 + 0.65 * breathe(secf, 2.0));

    // XTokenHub TPS：把 WS 2Hz 样本限量到 1Hz 落 UI（无新样本则不碰，不产生渲染）
    {
        let seq = TPS_SEQ.load(Ordering::Relaxed);
        if seq != TPS_SEQ_DONE.swap(seq, Ordering::Relaxed) {
            let vals: Vec<f32> = {
                let wnd = TPS_WIN.lock().unwrap_or_else(|p| p.into_inner());
                wnd.iter().copied().collect()
            };
            let (line, area) = polyline(&vals, TPS_W, TPS_H, "");
            let (line_p, area_p) = polyline(&vals, TPS_W_P, TPS_H_P, "");
            let (line_s, area_s) = polyline(&vals, TPS_W_S, TPS_H, "");
            let cur = vals.last().copied().unwrap_or(0.0);
            let avg = if vals.is_empty() { 0.0 } else { vals.iter().sum::<f32>() / vals.len() as f32 };
            let peak = vals.iter().cloned().fold(0.0f32, f32::max);
            let info = format!("滑窗均值 {avg:.0} · 峰值 {peak:.0} tokens/s · 采样 {}/{TPS_POINTS}", vals.len());
            let tok = ui.global::<Tok>();
            tok.set_tps(cur);
            tok.set_tps_str(format!("{cur:.0}").into());
            tok.set_streams(TPS_STREAMS.load(Ordering::Relaxed));
            tok.set_tps_line(line.into());
            tok.set_tps_area(area.into());
            tok.set_tps_line_p(line_p.into());
            tok.set_tps_area_p(area_p.into());
            tok.set_tps_line_s(line_s.into());
            tok.set_tps_area_s(area_s.into());
            tok.set_tps_info(info.into());
        }
    }

    let wd = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"][now.weekday().num_days_from_monday() as usize];
    clk.set_date_line(format!("{}月{}日  {wd}", now.month(), now.day()).into());

    let left_sec = 86400.0 - (now.hour() as f64 * 3600.0 + now.minute() as f64 * 60.0 + now.second() as f64);
    let ls = left_sec as i64;
    clk.set_meta1(
        format!(
            "第 {} 周 · 第 {} 天 / {} · 距零点 {:02}:{:02}:{:02}",
            now.iso_week().week(),
            now.ordinal(),
            days_in_year(now.year()),
            ls / 3600,
            (ls % 3600) / 60,
            ls % 60
        )
        .into(),
    );
    clk.set_meta2(
        format!(
            "时区 {} {} · 时间戳 {} · 第 {} 季度",
            now.format("%Z"),
            now.format("%:z"),
            now.timestamp(),
            (now.month() - 1) / 3 + 1
        )
        .into(),
    );

    // 时间进度（今日/本周/本月/本年）
    let sec_day = now.hour() as f64 * 3600.0 + now.minute() as f64 * 60.0 + now.second() as f64;
    let wd_f = now.weekday().num_days_from_monday() as f64;
    let dim = month_days(now.year(), now.month()) as f64;
    let doy = now.ordinal() as f64;
    let diy = days_in_year(now.year()) as f64;
    let rows = vec![
        ("今日", sec_day / 86400.0 * 100.0, short_span(86400.0 - sec_day)),
        (
            "本周",
            (wd_f * 86400.0 + sec_day) / (7.0 * 86400.0) * 100.0,
            short_span(7.0 * 86400.0 - wd_f * 86400.0 - sec_day),
        ),
        (
            "本月",
            ((now.day() as f64 - 1.0) * 86400.0 + sec_day) / (dim * 86400.0) * 100.0,
            short_span((dim - now.day() as f64) * 86400.0 + left_sec),
        ),
        (
            "本年",
            ((doy - 1.0) * 86400.0 + sec_day) / (diy * 86400.0) * 100.0,
            short_span((diy - doy) * 86400.0 + left_sec),
        ),
    ];
    let prog: Vec<crate::ProgRow> = rows
        .into_iter()
        .map(|(l, p, r)| crate::ProgRow {
            label: l.into(),
            pct: p as f32,
            pct_str: format!("{p:.1}").into(),
            left: r.into(),
        })
        .collect();
    clk.set_prog(sync_model(clk.get_prog(), prog));

    // 世界时钟（30s 缓存子进程）
    {
        let mut g = world().lock().unwrap_or_else(|p| p.into_inner());
        let stale = g.as_ref().map(|(t, _)| t.elapsed() >= Duration::from_secs(30)).unwrap_or(true);
        if stale {
            *g = Some((Instant::now(), fetch_world()));
        }
        if let Some((_, rows)) = g.as_ref() {
            let cities: Vec<crate::CityRow> = rows
                .iter()
                .map(|(n, m, o, t)| crate::CityRow { name: n.into(), mark: m.into(), offset: o.into(), time: t.into() })
                .collect();
            clk.set_world(sync_model(clk.get_world(), cities));
        }
    }

    // 日出日落：30s 重算一次（吸收天气更新），相位每秒推进
    {
        let mut g = sun().lock().unwrap_or_else(|p| p.into_inner());
        let stale = g.as_ref().map(|s| s.at.elapsed() >= Duration::from_secs(30)).unwrap_or(true);
        if stale {
            let today = now.date_naive();
            let (rise, set, from_api) = weather_sun(today);
            let noon = solar_noon(today).unwrap_or(12.0);
            let tomorrow = weather_sun2().or_else(|| today.succ_opt().and_then(sun_times));
            *g = Some(SunState {
                rise,
                set,
                noon,
                day_len: (set - rise).rem_euclid(24.0),
                tomorrow,
                from_api,
                at: Instant::now(),
            });
        }
        if let Some(s) = g.as_ref() {
            let now_h = now.hour() as f64 + now.minute() as f64 / 60.0 + now.second() as f64 / 3600.0;
            let is_day = now_h >= s.rise && now_h <= s.set;
            let night_len = (24.0 - s.day_len).max(0.01);
            let (pct, line) = if is_day {
                (
                    (now_h - s.rise) / s.day_len * 100.0,
                    format!("白天 · 剩余 {}", hm_span(s.set - now_h)),
                )
            } else {
                let elapsed = if now_h < s.rise { 24.0 - s.set + now_h } else { now_h - s.set };
                (
                    elapsed / night_len * 100.0,
                    format!("夜间 · 距日出 {}", hm_span((24.0 - now_h + s.rise).rem_euclid(24.0))),
                )
            };
            clk.set_sun_rise(hhmm(s.rise).into());
            clk.set_sun_set(hhmm(s.set).into());
            clk.set_day_len(hm_span(s.day_len).into());
            clk.set_noon(hhmm(s.noon).into());
            clk.set_is_day(is_day);
            clk.set_phase_pct(pct as f32);
            clk.set_phase_line(line.into());
            clk.set_sun_src(if s.from_api { "来源 天气接口" } else { "来源 本地推算" }.into());
            if let Some((r2, s2)) = s.tomorrow {
                let len2 = (s2 - r2).rem_euclid(24.0);
                let delta = ((len2 - s.day_len) * 60.0).round() as i64;
                clk.set_tomorrow(
                    format!(
                        "明日 {} / {} · 昼长 {}（{}{}m）",
                        hhmm(r2),
                        hhmm(s2),
                        hm_span(len2),
                        if delta > 0 { "+" } else { "" },
                        delta
                    )
                    .into(),
                );
            }
            // 弧线（固定 420x76 盒）+ 太阳位置
            clk.set_sun_arc("M 12 66 L 408 66 M 12 66 A 377.5 377.5 0 0 1 408 66".into());
            let t = if is_day {
                ((now_h - s.rise) / s.day_len).clamp(0.0, 1.0)
            } else if now_h < s.rise {
                0.0
            } else {
                1.0
            };
            let half = (198.0_f64 / 377.5).asin();
            let phi = -half + t * 2.0 * half;
            clk.set_sun_x((210.0 + 377.5 * phi.sin()) as f32);
            clk.set_sun_y((387.5 - 377.5 * phi.cos()) as f32);
        }
    }
}

type SunPair = Option<(f64, f64)>;

/// 读背光 DPMS 状态（msm 把 bl_power=4 当熄屏）；读失败视为亮屏（fail-open）。
fn read_screen_on() -> bool {
    std::fs::read_to_string("/sys/class/backlight/ae94000.dsi.0/bl_power").map(|s| s.trim() != "4").unwrap_or(true)
}

/// 熄屏降负载监视：poll bl_power（灭 1s / 亮 3s），连续 2 次读到新状态才切换。
/// 亮屏瞬间：同步 Ui.screen-on → 立即补一轮时钟 tick → 置刷新请求，
/// sys-poll / token-poll 下一轮（≤2s / ≤5s）全量恢复。
fn spawn_screen_watch(w: Weak<App>) {
    std::thread::Builder::new()
        .name("screen-watch".into())
        .spawn(move || {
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
        })
        .expect("screen-watch 线程启动失败");
}

static WEATHER: OnceLock<Mutex<WeatherNow>> = OnceLock::new();

#[derive(Default, Clone)]
struct WeatherNow {
    ok: bool,
    #[allow(dead_code)]
    updated: Option<Instant>,
    temp_c: f64,
    feels_c: f64,
    humidity: f64,
    code: u32,
    wind_ms: f64,
    wind_dir: f64,
    t_max: f64,
    t_min: f64,
    precip_prob: f64,
    precip_mm: f64,
    sunrise: Option<String>,
    sunset: Option<String>,
    sunrise2: Option<String>,
    sunset2: Option<String>,
}

fn weather_cell() -> &'static Mutex<WeatherNow> {
    WEATHER.get_or_init(|| Mutex::new(WeatherNow::default()))
}

/// 当日 (日出, 日落, 是否来自天气接口)：优先接口，退回本地推算。
fn weather_sun(today: NaiveDate) -> (f64, f64, bool) {
    let g = weather_cell().lock().unwrap_or_else(|p| p.into_inner());
    if let (Some(r), Some(st)) = (g.sunrise.as_deref(), g.sunset.as_deref())
        && let (Some(rh), Some(sh)) = (parse_hhmm(r), parse_hhmm(st))
    {
        return (rh, sh, true);
    }
    drop(g);
    let (r, s) = sun_times(today).unwrap_or((6.5, 18.5));
    (r, s, false)
}

fn weather_sun2() -> SunPair {
    let g = weather_cell().lock().unwrap_or_else(|p| p.into_inner());
    let r = g.sunrise2.as_deref().and_then(parse_hhmm);
    let s = g.sunset2.as_deref().and_then(parse_hhmm);
    r.zip(s)
}

fn fetch_world() -> Vec<CityRowSigned> {
    const CITIES: &[(&str, &str)] = &[
        ("东京", "Asia/Tokyo"),
        ("伦敦", "Europe/London"),
        ("纽约", "America/New_York"),
        ("洛杉矶", "America/Los_Angeles"),
        ("巴黎", "Europe/Paris"),
        ("UTC", "UTC"),
    ];
    let today = Local::now().date_naive();
    let mut out = Vec::new();
    for (name, tz) in CITIES {
        let ok = std::process::Command::new("date")
            .env("TZ", tz)
            .arg("+%H:%M|%z|%Y-%m-%d")
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
        match ok {
            Some(s) => {
                let mut it = s.split('|');
                let time = it.next().unwrap_or("--:--").to_string();
                let raw = it.next().unwrap_or("?");
                // +0900 → +09:00（%z 两侧平台都支持）
                let offset = if raw.len() == 5 { format!("{}:{}", &raw[..3], &raw[3..]) } else { raw.to_string() };
                let mark = it
                    .next()
                    .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
                    .map(|d| match (d - today).num_days() {
                        -1 => " · 昨天",
                        1 => " · 明天",
                        _ => "",
                    })
                    .unwrap_or("");
                out.push((name.to_string(), mark.to_string(), offset, time));
            }
            None => out.push((name.to_string(), String::new(), "?".into(), "--:--".into())),
        }
    }
    out
}

/// 天气线程：curl Open-Meteo（设备无 TLS 版 ureq，直连失败再试绕代理），15 分钟一刷。
fn spawn_weather_feed(w: Weak<App>) {
    std::thread::Builder::new()
        .name("weather-feed".into())
        .spawn(move || {
            loop {
                if let Some(wv) = fetch_weather() {
                    let ok = wv.ok;
                    let note = if ok {
                        "西安 · Open-Meteo".to_string()
                    } else {
                        "离线 · 显示上次数据".to_string()
                    };
                    let (temp_s, desc, wet) = if ok {
                        (format!("{:.0}", wv.temp_c), code_desc(wv.code).to_string(), is_wet(wv.code))
                    } else {
                        ("--".into(), "--".into(), false)
                    };
                    let feels = format!("体感 {:.0}°", wv.feels_c);
                    let wind = format!("{} {:.1} m/s", wind_dir_cn(wv.wind_dir), wv.wind_ms);
                    let range = format!("今日 {:.0}~{:.0}°C · 降水概率 {:.0}%", wv.t_min, wv.t_max, wv.precip_prob);
                    let extra = format!(
                        "湿度 {:.0}% · 降水 {:.1}mm · 日出 {} · 日落 {}",
                        wv.humidity,
                        wv.precip_mm,
                        wv.sunrise.clone().unwrap_or_else(|| "--:--".into()),
                        wv.sunset.clone().unwrap_or_else(|| "--:--".into()),
                    );
                    {
                        let mut g = weather_cell().lock().unwrap_or_else(|p| p.into_inner());
                        if ok {
                            *g = wv.clone();
                        }
                    }
                    let ok2 = ok;
                    w.ui_in_event_loop(move |ui| {
                        let clk = ui.global::<Clk>();
                        clk.set_w_ok(ok2);
                        clk.set_w_temp(temp_s.into());
                        clk.set_w_desc(desc.into());
                        clk.set_w_wet(wet);
                        clk.set_w_feels(feels.into());
                        clk.set_w_wind(wind.into());
                        clk.set_w_range(range.into());
                        clk.set_w_extra(extra.into());
                        clk.set_w_note(note.into());
                    })
                    .ok();
                }
                std::thread::sleep(Duration::from_secs(900));
            }
        })
        .expect("weather-feed 线程启动失败");
}

fn fetch_weather() -> Option<WeatherNow> {
    let url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={LAT}&longitude={LON}\
         &current=temperature_2m,relative_humidity_2m,apparent_temperature,weather_code,\
wind_speed_10m,wind_direction_10m,precipitation\
         &daily=temperature_2m_max,temperature_2m_min,precipitation_probability_max,sunrise,sunset\
         &wind_speed_unit=ms&timezone=Asia%2FShanghai&forecast_days=2"
    );
    let attempts: [Vec<&str>; 2] = [
        vec!["-s", "--max-time", "20", "-H", "Accept: application/json", &url],
        vec!["-s", "--max-time", "20", "--noproxy", "*", "-H", "Accept: application/json", &url],
    ];
    for args in &attempts {
        if let Ok(out) = std::process::Command::new("curl").args(args).output()
            && out.status.success()
            && let Some(w) = parse_weather(&String::from_utf8_lossy(&out.stdout))
        {
            return Some(WeatherNow { ok: true, updated: Some(Instant::now()), ..w });
        }
    }
    // 失败：保留上次数据（ok 置 false 让界面标注离线）
    let g = weather_cell().lock().unwrap_or_else(|p| p.into_inner());
    let mut w = g.clone();
    w.ok = false;
    drop(g);
    Some(w)
}

fn parse_weather(body: &str) -> Option<WeatherNow> {
    let v: Value = serde_json::from_str(body).ok()?;
    let cur = v.get("current")?;
    let daily = v.get("daily")?;
    let num = |o: &Value, k: &str| o.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0);
    let nth = |o: &Value, k: &str, i: usize| -> Option<String> {
        o.get(k)?.as_array()?.get(i)?.as_str().map(|s| s.to_string())
    };
    let first_num = |o: &Value, k: &str| {
        o.get(k).and_then(|x| x.as_array()).and_then(|a| a.first()).and_then(|v| v.as_f64()).unwrap_or(0.0)
    };
    let hhmm_of = |s: Option<String>| -> Option<String> {
        s.and_then(|s| s.split('T').nth(1).map(|t| t.chars().take(5).collect()))
    };
    Some(WeatherNow {
        temp_c: num(cur, "temperature_2m"),
        feels_c: num(cur, "apparent_temperature"),
        humidity: num(cur, "relative_humidity_2m"),
        code: num(cur, "weather_code") as u32,
        wind_ms: num(cur, "wind_speed_10m"),
        wind_dir: num(cur, "wind_direction_10m"),
        t_max: first_num(daily, "temperature_2m_max"),
        t_min: first_num(daily, "temperature_2m_min"),
        precip_prob: first_num(daily, "precipitation_probability_max"),
        precip_mm: num(cur, "precipitation"),
        sunrise: hhmm_of(nth(daily, "sunrise", 0)),
        sunset: hhmm_of(nth(daily, "sunset", 0)),
        sunrise2: hhmm_of(nth(daily, "sunrise", 1)),
        sunset2: hhmm_of(nth(daily, "sunset", 1)),
        ..Default::default()
    })
}

fn code_desc(c: u32) -> &'static str {
    match c {
        0 => "晴",
        1 => "少云",
        2 => "多云",
        3 => "阴",
        45 | 48 => "雾",
        51 => "小毛毛雨",
        53 => "毛毛雨",
        55 => "大毛毛雨",
        61 => "小雨",
        63 => "中雨",
        65 => "大雨",
        66 | 67 => "冻雨",
        71 => "小雪",
        73 => "中雪",
        75 => "大雪",
        80 => "小阵雨",
        81 => "中阵雨",
        82 => "大阵雨",
        95 => "雷阵雨",
        96 | 99 => "雷阵雨伴冰雹",
        _ => "未知",
    }
}

fn wind_dir_cn(deg: f64) -> &'static str {
    const DIRS: [&str; 8] = ["北", "东北", "东", "东南", "南", "西南", "西", "西北"];
    let idx = (((deg % 360.0) + 360.0) % 360.0 / 45.0).round() as usize % 8;
    DIRS[idx]
}

fn is_wet(c: u32) -> bool {
    matches!(c, 51..=67 | 71..=77 | 80..=82 | 85 | 86 | 95..=99)
}

// ────────────────────────── 系统轮询线程 ──────────────────────────

/// hardware 侧最新值（apply_overview 组合电池胶囊/底部信息行时读取；
/// protocol_label 只在 hardware 接口里有，overview 的 battery 节点没有）。
struct HwLatest {
    /// 三态：`wired`（USB）/ `wireless` / `none`
    charge_source: String,
    /// 充电器侧实测电压（µV，驱动在非充电态固定返回 0）
    charger_voltage_uv: f64,
    /// 充电器侧实测电流（µA，同上）
    charger_current_ua: f64,
    /// 充电功率（W，充电器侧；驱动无读数时为 0）
    power_w: f64,
    /// 当前充电限流（已格式化，如 "1.9A"）
    limit_s: String,
    brightness: String,
    protocol: String,
}

static HW_LATEST: Mutex<HwLatest> = Mutex::new(HwLatest {
    charge_source: String::new(),
    charger_voltage_uv: 0.0,
    charger_current_ua: 0.0,
    power_w: 0.0,
    limit_s: String::new(),
    brightness: String::new(),
    protocol: String::new(),
});

fn spawn_system_poller(w: Weak<App>) {
    std::thread::Builder::new()
        .name("sys-poll".into())
        .spawn(move || {
            let mut prev_net: HashMap<String, (u64, u64, i64)> = HashMap::new();
            let mut cpu_hist: Vec<f32> = Vec::new();
            let mut mem_hist: Vec<f32> = Vec::new();
            let mut fail = 0u32;
            let mut it = 0u64;
            // 静态系统信息（发行版 / 内核 / 机型）只在启动后拉一次，失败则下轮重试
            let mut sys_info_loaded = false;
            loop {
                it += 1;
                // 熄屏降负载：跳过拉取与上屏（screen-watch 负责唤醒，醒来 ≤2s 恢复）
                if !SCREEN_ON.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_secs(2));
                    continue;
                }
                if !sys_info_loaded && let Ok(v) = fetch_json(&format!("{BASE}/system/info")) {
                    apply_sys_info(&w, &v);
                    sys_info_loaded = true;
                }
                match fetch_json(&format!("{BASE}/system/overview")) {
                    Ok(ov) => {
                        fail = 0;
                        let ts = jf(&ov, "timestamp") as i64;
                        // 网速差分
                        let mut rx_sum = 0.0f64;
                        let mut tx_sum = 0.0f64;
                        let mut ip = "--".to_string();
                        if let Some(nets) = ov.get("network").and_then(|v| v.as_array()) {
                            for n in nets {
                                if !jb(n, "is_up") || js(n, "name") == "lo" {
                                    continue;
                                }
                                let name = js(n, "name");
                                let rx = jf(n, "rx_bytes") as u64;
                                let tx = jf(n, "tx_bytes") as u64;
                                if ip == "--"
                                    && let Some(v4) = n
                                        .get("ip_addresses")
                                        .and_then(|v| v.as_array())
                                        .and_then(|a| a.iter().find(|i| !i.as_str().unwrap_or("").contains(':')))
                                        .and_then(|i| i.as_str())
                                {
                                    ip = v4.to_string();
                                }
                                if let Some(&(prx, ptx, pts)) = prev_net.get(&name) {
                                    let dt = (ts - pts) as f64;
                                    if dt > 0.0 {
                                        rx_sum += rx.saturating_sub(prx) as f64 / dt;
                                        tx_sum += tx.saturating_sub(ptx) as f64 / dt;
                                    }
                                }
                                prev_net.insert(name, (rx, tx, ts));
                            }
                        }
                        // 历史环形（等化器）
                        let cpu = ov.pointer("/cpu/overall_usage").and_then(|v| v.as_f64()).unwrap_or(0.0);
                        let mem_pct = ov.pointer("/memory/usage_percent").and_then(|v| v.as_f64()).unwrap_or(0.0);
                        push_hist(&mut cpu_hist, cpu as f32, HIST_BARS);
                        push_hist(&mut mem_hist, mem_pct as f32, HIST_BARS);

                        apply_overview(&w, &ov, &ip, rx_sum, tx_sum, &cpu_hist, &mem_hist);
                    }
                    Err(e) => {
                        fail += 1;
                        tracing_or_log(&format!("overview 拉取失败({fail}): {e}"));
                        if fail >= 3 {
                            let w2 = w.clone();
                            w2.ui_in_event_loop(|ui| {
                                ui.global::<Sys>().set_online(false);
                            })
                            .ok();
                        }
                    }
                }

                if it.is_multiple_of(2) {
                    if let Ok(v) = fetch_json(&format!("{BASE}/hardware")) {
                        apply_hardware(&w, &v);
                    }
                    if let Ok(v) = fetch_json(&format!("{BASE}/process")) {
                        apply_process(&w, &v);
                    }
                }
                if it.is_multiple_of(5) {
                    if let Ok(v) = fetch_json(&format!("{BASE}/disk")) {
                        apply_disk(&w, &v);
                    }
                    if let Ok(v) = fetch_json(&format!("{BASE}/network/wifi")) {
                        apply_wifi(&w, &v);
                    }
                    if let Ok(v) = fetch_json(&format!("{BASE}/network/bluetooth")) {
                        apply_bluetooth(&w, &v);
                    }
                    if let Ok(v) = fetch_json(&format!("{BASE}/network/gps")) {
                        apply_gps(&w, &v);
                    }
                }
                if it.is_multiple_of(15) {
                    apply_services(&w);
                    if let Ok(v) = fetch_json(&format!("{BASE}/alerts")) {
                        apply_alerts(&w, &v);
                    }
                }
                std::thread::sleep(Duration::from_secs(2));
            }
        })
        .expect("sys-poll 线程启动失败");
}

fn push_hist(v: &mut Vec<f32>, x: f32, cap: usize) {
    v.push(x);
    while v.len() > cap {
        v.remove(0);
    }
}

pub(crate) fn tracing_or_log(msg: &str) {
    eprintln!("[panel] {} {msg}", now_stamp());
}

/// 日志时间戳（毫秒）：排查「开机后触摸多久才恢复」这类问题必须有时间轴。
pub(crate) fn now_stamp() -> String {
    chrono::Local::now().format("%H:%M:%S%.3f").to_string()
}

fn hostname() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname").map(|s| s.trim().to_string()).unwrap_or_else(|_| {
        std::process::Command::new("hostname")
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_else(|| "device".into())
    })
}

fn battery_status_cn(status: &str) -> (String, bool) {
    match status {
        "Charging" => ("充电中".into(), true),
        "Supplement" => ("电池补压".into(), false),
        "Full" => ("已充满".into(), false),
        "Discharging" => ("放电中".into(), false),
        "Not charging" => ("未充电".into(), false),
        other => (other.to_string(), false),
    }
}

fn apply_overview(w: &Weak<App>, ov: &Value, ip: &str, rx: f64, tx: f64, cpu_hist: &[f32], mem_hist: &[f32]) {
    let ov = ov.clone();
    let cpu_usage = ov.pointer("/cpu/overall_usage").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let cores: Vec<crate::CoreRow> = ov
        .pointer("/cpu/cores")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .map(|c| crate::CoreRow {
                    id: jf(c, "id") as i32,
                    usage: jf(c, "usage") as f32,
                    freq: format!("{}", jf(c, "frequency_mhz") as i64).into(),
                })
                .collect()
        })
        .unwrap_or_default();
    let mut thermal: Vec<(String, f64)> = ov
        .get("thermal")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().map(|t| (js(t, "name").replace("-thermal", ""), jf(t, "temp_celsius"))).collect())
        .unwrap_or_default();
    thermal.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let thermal_rows: Vec<crate::ThermalRow> = thermal
        .into_iter()
        .take(6)
        .map(|(n, t)| crate::ThermalRow { name: n.into(), temp: t as f32, temp_str: format!("{t:.1}").into() })
        .collect();

    let mem_used = ji(ov.pointer("/memory").unwrap_or(&json!({})), "used_mb");
    let mem = ov.get("memory").cloned().unwrap_or(json!({}));
    let mem_total = ji(&mem, "total_mb");
    let mem_avail = ji(&mem, "available_mb");
    let swap_u = ji(&mem, "swap_used_mb");
    let swap_t = ji(&mem, "swap_total_mb");

    let bat = ov.get("battery").cloned().unwrap_or(json!({}));
    let bat_pct =
        if ji(&bat, "display_capacity_pct") > 0 { ji(&bat, "display_capacity_pct") } else { ji(&bat, "capacity") };
    let (charge_source, hw_protocol, hw_brightness, chg_v_uv, chg_i_ua, hw_power, hw_limit) = {
        let g = HW_LATEST.lock().unwrap_or_else(|p| p.into_inner());
        (
            g.charge_source.clone(),
            g.protocol.clone(),
            g.brightness.clone(),
            g.charger_voltage_uv,
            g.charger_current_ua,
            g.power_w,
            g.limit_s.clone(),
        )
    };
    // 三态：USB / 无线 / 未充电。charger_online 只代表 USB，不能用它判断无线
    let powered = matches!(charge_source.as_str(), "wired" | "wireless");
    let wireless = charge_source == "wireless";
    let source_label = match charge_source.as_str() {
        "wired" => "USB 充电",
        "wireless" => "无线充电",
        _ => "未充电",
    };
    let (mut status_cn, mut charging) = battery_status_cn(&js(&bat, "status"));
    // qcom-battery/status 在无线充电时可能仍报 Discharging，以 idt 三态为准；
    // 「电池补压」是已确认的独立状态，不能被改写成「无线充电」。
    if wireless && matches!(status_cn.as_str(), "充电中" | "放电中" | "未充电") {
        status_cn = "无线充电".into();
        charging = true;
    }
    let protocol = if hw_protocol.is_empty() { js(&bat, "protocol_label") } else { hw_protocol };
    let pill = if powered {
        if protocol.is_empty() { source_label.to_string() } else { format!("{source_label} · {protocol}") }
    } else {
        status_cn.to_string()
    };
    let remain = match ji(&bat, "time_left_min") {
        0 => "--".to_string(),
        n if n > 0 => format!("{}h{}m", n / 60, n % 60),
        n => format!("充{}h{}m", (-n) / 60, (-n) % 60),
    };
    let health = jf(&bat, "health_percent");
    let health_s = if health > 0.0 {
        format!("健康 {:.0}%（实际 {:.1}Ah） · ", health, jf(&bat, "capacity_mah") / 1000.0)
    } else {
        String::new()
    };
    let bat_limit = format!("{}上限 {}%", health_s, ji(&bat, "effective_max_pct"));
    let mut limit2 = if hw_brightness.is_empty() || hw_brightness == "--" {
        String::new()
    } else {
        format!("背光 {}%", hw_brightness)
    };
    if jb(&bat, "is_degraded") {
        limit2.push_str(if limit2.is_empty() { "容量已下降" } else { " · 容量已下降" });
    } else if jb(&bat, "at_charge_limit") {
        limit2.push_str(if limit2.is_empty() { "已到充电上限" } else { " · 已到充电上限" });
    }
    let bat_limit2 = if powered {
        format!("限流 {}{}{}", hw_limit, if limit2.is_empty() { "" } else { " · " }, limit2)
    } else {
        limit2
    };
    // 充电电压/电流：充电器侧有读数就用（仅 status=Charging 时驱动才给），
    // 充满/未充电时 qcom_smbx 固定返回 0，回退到电池侧，标签随之变成「电池…」。
    let bat_v = jf(&bat, "voltage_v");
    let bat_i = jf(&bat, "current_ma").abs();
    let chg_v = if chg_v_uv > 0.0 { format!("{:.2}V", chg_v_uv / 1_000_000.0) } else { format!("{bat_v:.2}V") };
    let chg_i = if chg_i_ua.abs() >= 1_000_000.0 {
        format!("{:.2}A", chg_i_ua.abs() / 1_000_000.0)
    } else if chg_i_ua.abs() > 0.0 {
        format!("{:.0}mA", chg_i_ua.abs() / 1000.0)
    } else {
        format!("{bat_i:.0}mA")
    };
    // 电池功率：充满/仅供电时没有功率流入，直接给状态，不再显示 0.0W
    let power_str = if powered && !charging { status_cn.to_string() } else { format!("{:.1}W", jf(&bat, "power_w")) };
    // 充电功率：充电中优先取充电器侧输入功率，驱动无读数时（无线）回退电池侧
    let chg_p = if !powered {
        "--".to_string()
    } else if charging {
        let pw = if hw_power > 0.05 { hw_power } else { jf(&bat, "power_w") };
        format!("{pw:.1}W")
    } else {
        status_cn.to_string()
    };

    let mihomo = ov.get("mihomo").cloned().unwrap_or(json!({}));
    let uptime = jf(&ov, "uptime") as i64;
    let load = ov
        .get("load_avg")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().map(|v| format!("{:.2}", v.as_f64().unwrap_or(0.0))).collect::<Vec<_>>().join(" / "))
        .unwrap_or_else(|| "-- / -- / --".into());

    let cpu_hist_rows: Vec<f32> = pad_hist(cpu_hist, HIST_BARS);
    let mem_hist_rows: Vec<f32> = pad_hist(mem_hist, HIST_BARS);

    let w2 = w.clone();
    let ip = ip.to_string();
    w2.ui_in_event_loop(move |ui| {
        let sys = ui.global::<Sys>();
        sys.set_online(true);
        sys.set_hostname(hostname().into());
        sys.set_ip(ip.into());
        sys.set_uptime(fmt_uptime(uptime).into());
        sys.set_load(load.into());
        sys.set_procs_count(format!("{}", ji(&ov, "process_count")).into());
        sys.set_cpu_usage(cpu_usage as f32);
        sys.set_cpu_str(format!("{cpu_usage:.1}").into());
        sys.set_cores(sync_model(sys.get_cores(), cores));
        sys.set_cpu_history(sync_model(sys.get_cpu_history(), cpu_hist_rows));
        sys.set_governor({
            // governor 不在 overview 里，由 hardware 轮询补充；此处保留旧值
            let g = sys.get_governor().to_string();
            if g.is_empty() { "--".into() } else { g.into() }
        });

        let thermal_model = thermal_rows;
        sys.set_thermal(sync_model(sys.get_thermal(), thermal_model));

        let mem_pct = jf(&mem, "usage_percent");
        sys.set_mem_pct(mem_pct as f32);
        sys.set_mem_str(format!("{mem_pct:.1}").into());
        sys.set_mem_used(fmt_mb(mem_used).into());
        sys.set_mem_total(fmt_mb(mem_total).into());
        sys.set_mem_avail(fmt_mb(mem_avail).into());
        sys.set_mem_swap(format!("{swap_u}/{swap_t} MB").into());
        sys.set_mem_history(sync_model(sys.get_mem_history(), mem_hist_rows));

        sys.set_bat_pct(bat_pct as f32);
        sys.set_bat_str(format!("{bat_pct}").into());
        sys.set_bat_pill(pill.into());
        sys.set_bat_charging(charging);
        sys.set_bat_protocol(protocol.into());
        sys.set_bat_voltage(format!("{:.2}", jf(&bat, "voltage_v")).into());
        sys.set_bat_current(format!("{:.0}", jf(&bat, "current_ma").abs()).into());
        sys.set_bat_power_str(power_str.into());
        sys.set_bat_chg_p(chg_p.into());
        sys.set_bat_chg_v(chg_v.into());
        sys.set_bat_chg_i(chg_i.into());
        let bt = jf(&bat, "temp_celsius");
        sys.set_bat_temp(bt as f32);
        sys.set_bat_temp_str(format!("{bt:.1} °C").into());
        sys.set_bat_remain(remain.into());
        sys.set_bat_limit(bat_limit.into());
        sys.set_bat_limit2(bat_limit2.into());
        sys.set_bat_ring(ring_arc(bat_pct as f64).into());

        sys.set_rx(fmt_speed(rx).into());
        sys.set_tx(fmt_speed(tx).into());
        let vpn_ok = jb(&mihomo, "available");
        sys.set_vpn_ok(vpn_ok);
        sys.set_vpn_kind(if jb(&mihomo, "tun_enabled") { "TUN" } else { "代理" }.into());
        sys.set_vpn_node(vpn_node_text(&mihomo).into());
        sys.set_vpn_conn(format!("连接 {}", ji(&mihomo, "connection_count")).into());
        sys.set_vpn_mode(format!("{} 模式", js(&mihomo, "mode")).into());
    })
    .ok();
}

fn pad_hist(v: &[f32], cap: usize) -> Vec<f32> {
    let mut out = vec![0.0f32; cap];
    let n = v.len().min(cap);
    out[cap - n..].copy_from_slice(&v[v.len() - n..]);
    out
}

fn apply_hardware(w: &Weak<App>, v: &Value) {
    let gpu = v.get("gpu").cloned().unwrap_or(json!({}));
    let charging = v.get("charging").cloned().unwrap_or(json!({}));
    let brightness = v.get("brightness").cloned().unwrap_or(json!({}));
    let suspended = jb(&gpu, "suspended");
    let cur = jf(&gpu, "cur_freq_mhz") as i64;
    let min = jf(&gpu, "min_freq_mhz") as i64;
    let max = jf(&gpu, "max_freq_mhz") as i64;
    let gov = js(&gpu, "governor");
    let gpu_pct = if max > 0 { cur as f64 / max as f64 * 100.0 } else { 0.0 };
    let freq_s = if suspended { "休眠".to_string() } else { format!("{cur}") };
    let range = format!("调速区间 {min}–{max}MHz · {}", if gov.is_empty() { "n/a" } else { &gov });
    // 三态来源；旧版服务端没有 charge_source 字段时按 USB online 兜底
    let charge_source = match js(&charging, "charge_source") {
        s if s.is_empty() => {
            if jb(&charging, "charger_online") {
                "wired".to_string()
            } else {
                "none".to_string()
            }
        }
        s => s,
    };
    let protocol = js(&charging, "protocol_label");
    let current_max = jf(&charging, "current_max_ua") as i64;
    let limit_s = if current_max >= 1_000_000 {
        format!("{:.1}A", current_max as f64 / 1_000_000.0)
    } else if current_max > 0 {
        format!("{}mA", current_max / 1000)
    } else {
        "--".to_string()
    };
    let br = jf(&brightness, "percent") as i64;
    // 熄屏检测（msm 把 bl_power=4 当 DPMS）
    let screen_on = read_screen_on();
    {
        let mut g = HW_LATEST.lock().unwrap_or_else(|p| p.into_inner());
        *g = HwLatest {
            charge_source,
            charger_voltage_uv: jf(&charging, "charger_voltage_uv"),
            charger_current_ua: jf(&charging, "charger_current_ua"),
            power_w: jf(&charging, "power_w"),
            limit_s,
            brightness: format!("{br}"),
            protocol: protocol.clone(),
        };
    }

    w.ui_in_event_loop(move |ui| {
        let sys = ui.global::<Sys>();
        sys.set_gpu_suspended(suspended);
        sys.set_gpu_freq(freq_s.into());
        sys.set_gpu_range(range.into());
        sys.set_gpu_pct(gpu_pct as f32);
        sys.set_governor(if gov.is_empty() { "n/a".into() } else { gov.into() });
        ui.global::<Ui>().set_screen_on(screen_on);
        // 亮度回填：拖动期间跳过——轮询拿到的是请求落地前的旧值，回填会把旋钮拽回去
        let ui_g = ui.global::<Ui>();
        if !ui_g.get_bright_drag() {
            ui_g.set_brightness(br as f32);
            ui_g.set_brightness_text(format!("{br}%").into());
        }
    })
    .ok();
}

fn apply_process(w: &Weak<App>, v: &Value) {
    let mut rows: Vec<(i64, String, f64, i64)> = v
        .as_array()
        .map(|a| a.iter().map(|p| (ji(p, "pid"), js(p, "name"), jf(p, "cpu_usage"), ji(p, "memory_mb"))).collect())
        .unwrap_or_default();
    rows.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
    let count = rows.len();
    let procs: Vec<crate::ProcRow> = rows
        .into_iter()
        .take(5)
        .map(|(pid, name, cpu, mem)| crate::ProcRow {
            pid_str: format!("{pid}").into(),
            name: name.into(),
            cpu: cpu as f32,
            cpu_str: format!("{cpu:.1}").into(),
            mem: fmt_mb(mem).into(),
        })
        .collect();
    w.ui_in_event_loop(move |ui| {
        let sys = ui.global::<Sys>();
        sys.set_procs(sync_model(sys.get_procs(), procs));
        sys.set_procs_count(format!("{count}").into());
    })
    .ok();
}

fn apply_disk(w: &Weak<App>, v: &Value) {
    let root = v
        .as_array()
        .and_then(|a| a.iter().find(|d| js(d, "mount") == "/").or_else(|| a.first()))
        .cloned()
        .unwrap_or(json!({}));
    let pct = jf(&root, "usage_percent");
    let used = ji(&root, "used_mb");
    let total = ji(&root, "total_mb");
    let fs = js(&root, "fstype");
    let inode = jf(&root, "inode_percent");
    w.ui_in_event_loop(move |ui| {
        let sys = ui.global::<Sys>();
        sys.set_disk_pct(pct as f32);
        sys.set_disk_str(format!("{pct:.0}").into());
        sys.set_disk_used(fmt_mb(used).into());
        sys.set_disk_total(fmt_mb(total).into());
        sys.set_disk_fs(fs.into());
        sys.set_disk_inode(format!("{inode:.0}%").into());
    })
    .ok();
}

pub(crate) fn apply_wifi(w: &Weak<App>, v: &Value) {
    let connected = jb(v, "connected");
    let ssid = js(v, "ssid");
    let signal = jf(v, "signal_dbm") as i64;
    let band = js(v, "band");
    let ch = jf(v, "channel") as i64;
    let bitrate = js(v, "bitrate");
    let detail = if connected { format!("{band} · 信道{ch} · {bitrate}") } else { String::new() };
    w.ui_in_event_loop(move |ui| {
        let sys = ui.global::<Sys>();
        sys.set_wifi_ok(connected);
        sys.set_wifi_ssid(if connected { ssid.into() } else { "WiFi 未连接".into() });
        sys.set_wifi_signal(signal as i32);
        sys.set_wifi_signal_str(if connected { format!("{signal} dBm").into() } else { "--".into() });
        sys.set_wifi_detail(detail.into());
    })
    .ok();
}

fn apply_bluetooth(w: &Weak<App>, v: &Value) {
    let powered = jb(v, "powered");
    let mut connected = 0;
    if let Some(devs) = v.get("devices").and_then(Value::as_array) {
        connected = devs.iter().filter(|d| jb(d, "connected")).count();
    }
    let text = if powered {
        if connected > 0 { format!("蓝牙 开 · {connected} 台连接") } else { "蓝牙 开".to_string() }
    } else {
        "蓝牙 关".to_string()
    };
    w.ui_in_event_loop(move |ui| {
        let sys = ui.global::<Sys>();
        sys.set_bt(text.into());
        sys.set_bt_on(powered);
    })
    .ok();
}

/// 系统版本 / 内核版本 / 机型：设置页「系统」卡，静态信息只在启动后拉一次。
fn apply_sys_info(w: &Weak<App>, v: &Value) {
    let os = js(v, "os_pretty");
    let kernel = js(v, "kernel");
    let model = js(v, "model");
    w.ui_in_event_loop(move |ui| {
        let sys = ui.global::<Sys>();
        if !os.is_empty() {
            sys.set_os_version(os.into());
        }
        if !kernel.is_empty() {
            sys.set_kernel_version(kernel.into());
        }
        if !model.is_empty() {
            sys.set_device_model(model.into());
        }
    })
    .ok();
}

/// GPS 状态回填：开关来自 `perseus-gps.service`，定位文案来自 gpsd TPV mode。
/// 关闭时清空 gps-fix，按钮显示「已关闭」而不是残留的「3D 定位」。
fn apply_gps(w: &Weak<App>, v: &Value) {
    let on = jb(v, "enabled");
    let fix = match ji(v, "mode") {
        2 => "2D 定位",
        3 => "3D 定位",
        1 => "搜星中",
        _ => "",
    };
    w.ui_in_event_loop(move |ui| {
        let sys = ui.global::<Sys>();
        sys.set_gps_on(on);
        sys.set_gps_fix(if on { fix } else { "" }.into());
    })
    .ok();
}

fn apply_services(w: &Weak<App>) {
    let mut rows = Vec::new();
    for s in ["mihomo", "syncthing", "device-monitor", "xtokenhub"] {
        let state = std::process::Command::new("systemctl")
            .args(["is-active", s])
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_else(|| "unknown".into());
        let label = match state.as_str() {
            "active" => "运行",
            "inactive" => "停止",
            "failed" => "失败",
            _ => "未知",
        };
        rows.push(crate::SvcRow { name: s.into(), state: label.into() });
    }
    w.ui_in_event_loop(move |ui| {
        let sys = ui.global::<Sys>();
        sys.set_services(sync_model(sys.get_services(), rows));
    })
    .ok();
}

fn apply_alerts(w: &Weak<App>, v: &Value) {
    let first = v.as_array().and_then(|a| a.first()).cloned().unwrap_or(Value::Null);
    let (title, msg, time, level) = if first.is_null() {
        (String::new(), String::new(), String::new(), "info".to_string())
    } else {
        let ts = ji(&first, "timestamp");
        let time = chrono::DateTime::from_timestamp(ts, 0)
            .map(|d| {
                use chrono::TimeZone;
                Local.from_utc_datetime(&d.naive_utc()).format("%H:%M").to_string()
            })
            .unwrap_or_default();
        (js(&first, "title"), js(&first, "message"), time, js(&first, "level"))
    };
    w.ui_in_event_loop(move |ui| {
        let sys = ui.global::<Sys>();
        sys.set_alert_title(title.into());
        sys.set_alert_msg(msg.into());
        sys.set_alert_time(time.into());
        sys.set_alert_level(level.into());
    })
    .ok();
}

// ────────────────────────── Token 页轮询 ──────────────────────────

fn spawn_token_poller(w: Weak<App>) {
    std::thread::Builder::new()
        .name("xtb-poll".into())
        .spawn(move || {
            loop {
                // 熄屏降负载：跳过 stats 拉取与上屏（醒来 ≤5s 恢复，WS 样本照常进滑窗）
                if !SCREEN_ON.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_secs(5));
                    continue;
                }
                let midnight = Local::now()
                    .date_naive()
                    .and_hms_opt(0, 0, 0)
                    .and_then(|d| Local.from_local_datetime(&d).single())
                    .map(|d| d.timestamp())
                    .unwrap_or(0);
                let t0 = Instant::now();
                let today = fetch_json(&format!("{XTB}/stats/summary?since={midnight}")).ok();
                let d7 = fetch_json(&format!("{XTB}/stats/summary?hours=168")).ok();
                let trend = fetch_json(&format!("{XTB}/stats/trend?hours=168&bucket=day")).ok();
                let by_model = fetch_json(&format!("{XTB}/stats/by-model?hours=168")).ok();
                let by_channel = fetch_json(&format!("{XTB}/stats/by-channel?hours=168")).ok();
                let by_key = fetch_json(&format!("{XTB}/stats/by-key?hours=168")).ok();
                let lifetime = fetch_json(&format!("{XTB}/stats/lifetime")).ok();
                let forecast = fetch_json(&format!("{XTB}/stats/cost/forecast")).ok();
                let billing = fetch_json(&format!("{XTB}/settings/billing")).ok();
                let balances = fetch_json(&format!("{XTB}/channels/balances")).ok();
                let channels = fetch_json(&format!("{XTB}/channels")).ok();
                let rest_ok = today.is_some();
                let http_ms = t0.elapsed().as_millis();

                apply_token(
                    &w,
                    today.as_ref(),
                    d7.as_ref(),
                    trend.as_ref(),
                    by_model.as_ref(),
                    by_channel.as_ref(),
                    by_key.as_ref(),
                    lifetime.as_ref(),
                    forecast.as_ref(),
                    billing.as_ref(),
                    balances.as_ref(),
                    channels.as_ref(),
                    rest_ok,
                    http_ms,
                );

                // 15s 轮询；stats.updated 事件把间隔压到 5s
                let mut waited = 0u64;
                while waited < 15 {
                    std::thread::sleep(Duration::from_millis(500));
                    waited += 1; // 最快 5s 一刷：sleep 10 拍后允许
                    if waited >= 10 && REFRESH_REQUESTED.swap(false, Ordering::Relaxed) {
                        break;
                    }
                }
            }
        })
        .expect("xtb-poll 线程启动失败");
}

#[allow(clippy::too_many_arguments)]
fn apply_token(
    w: &Weak<App>,
    today: Option<&Value>,
    d7: Option<&Value>,
    trend: Option<&Value>,
    by_model: Option<&Value>,
    by_channel: Option<&Value>,
    by_key: Option<&Value>,
    lifetime: Option<&Value>,
    forecast: Option<&Value>,
    billing: Option<&Value>,
    balances: Option<&Value>,
    _channels: Option<&Value>,
    rest_ok: bool,
    http_ms: u128,
) {
    let empty = json!({});
    let today = today.unwrap_or(&empty);
    let d7 = d7.unwrap_or(&empty);
    let rate = billing.map(|b| jf(b, "usd_cny_rate")).filter(|r| *r > 0.0).unwrap_or(7.2);
    let currency = billing.map(|b| js(b, "display_currency")).filter(|c| !c.is_empty()).unwrap_or_else(|| "CNY".into());
    let is_cny = currency.eq_ignore_ascii_case("CNY");
    let money = |usd: f64| {
        if is_cny { format!("¥{:.2}", usd * rate) } else { format!("${usd:.2}") }
    };

    let total_req = ji(today, "total_requests");
    let success_rate =
        if total_req > 0 { ji(today, "success_requests") as f64 / total_req as f64 * 100.0 } else { 100.0 };

    let trend_pts: Vec<f32> = trend
        .and_then(|t| t.as_array())
        .map(|a| a.iter().map(|p| ji(p, "requests") as f32).collect())
        .unwrap_or_default();
    let (trend_line, trend_area) = polyline(&trend_pts, TREND_W, TREND_H, "");
    let (trend_line_p, trend_area_p) = polyline(&trend_pts, TREND_W_P, TREND_H, "");

    let total_all: i64 =
        by_model.and_then(|m| m.as_array()).map(|a| a.iter().map(|r| ji(r, "requests")).sum()).unwrap_or(0);
    let models: Vec<crate::RankRow> = by_model
        .and_then(|m| m.as_array())
        .map(|a| {
            a.iter()
                .take(5)
                .map(|r| {
                    let share = if total_all > 0 { ji(r, "requests") as f64 / total_all as f64 * 100.0 } else { 0.0 };
                    crate::RankRow {
                        name: js(r, "name").into(),
                        reqs: format!("{}", ji(r, "requests")).into(),
                        tokens: fmt_tokens(ji(r, "total_tokens")).into(),
                        cost: money(jf(r, "cost_usd")).into(),
                        share: share as f32,
                        share_str: format!("{share:.0}%").into(),
                    }
                })
                .collect()
        })
        .unwrap_or_default();

    let max_reqs = by_channel
        .and_then(|m| m.as_array())
        .map(|a| a.iter().map(|r| ji(r, "requests")).max().unwrap_or(1).max(1))
        .unwrap_or(1);
    let chans: Vec<crate::ChanRow> = by_channel
        .and_then(|m| m.as_array())
        .map(|a| {
            a.iter()
                .take(4)
                .map(|r| {
                    let name = js(r, "name");
                    let bal = balances.and_then(|b| b.get("items").and_then(|i| i.as_array())).and_then(|items| {
                        items.iter().find(|x| js(x, "channel_name") == name).and_then(|x| x.get("balance")).cloned()
                    });
                    let bal_s = match bal {
                        Some(b) if jf(&b, "total") > 0.0 => {
                            let cur = js(&b, "currency");
                            format!("余额 {}{:.2}", if cur == "CNY" { "¥" } else { "$" }, jf(&b, "total"))
                        }
                        _ => "余额 —".to_string(),
                    };
                    let avg_s = jf(r, "avg_ms") / 1000.0;
                    crate::ChanRow {
                        name: name.into(),
                        reqs: format!("{}", ji(r, "requests")).into(),
                        avg: format!("{avg_s:.1}s").into(),
                        cost: money(jf(r, "cost_usd")).into(),
                        balance: bal_s.into(),
                        share: (ji(r, "requests") as f64 / max_reqs as f64 * 100.0) as f32,
                        health: avg_s as f32,
                    }
                })
                .collect()
        })
        .unwrap_or_default();

    let key_total: i64 =
        by_key.and_then(|m| m.as_array()).map(|a| a.iter().map(|r| ji(r, "requests")).sum()).unwrap_or(0);
    let keys: Vec<crate::KeyRow> = by_key
        .and_then(|m| m.as_array())
        .map(|a| {
            a.iter()
                .take(4)
                .map(|r| {
                    let share = if key_total > 0 { ji(r, "requests") as f64 / key_total as f64 * 100.0 } else { 0.0 };
                    crate::KeyRow {
                        name: js(r, "name").into(),
                        reqs: format!("{} 次", ji(r, "requests")).into(),
                        share: format!("{share:.0}%").into(),
                        cost: money(jf(r, "cost_usd")).into(),
                    }
                })
                .collect()
        })
        .unwrap_or_default();

    let lt = lifetime.unwrap_or(&empty);
    let fc = forecast.unwrap_or(&empty);
    let proj = match fc.get("projected_usd").and_then(|v| v.as_f64()) {
        Some(v) => format!("预测今日 {}", money(v)),
        None => "预测今日 样本不足".to_string(),
    };
    let err_total = ji(d7, "total_requests");
    let err_cnt = ji(d7, "error_requests");
    let err_pct = if err_total > 0 { err_cnt as f64 / err_total as f64 * 100.0 } else { 0.0 };
    let avg_ms = jf(d7, "avg_duration_ms");
    let hit7 = jf(d7, "cache_hit_rate") * 100.0;
    let budget = if jf(billing.unwrap_or(&empty), "monthly_budget_usd") > 0.0 {
        format!("月预算 {}", money(jf(billing.unwrap_or(&empty), "monthly_budget_usd")))
    } else {
        "未设月预算".to_string()
    };

    let t_tokens_s = fmt_tokens(ji(today, "total_tokens"));
    let t_cached_s = fmt_tokens(ji(today, "cached_tokens"));
    let t_cost_s = money(jf(today, "cost_usd"));
    let t_hit_s = format!("{:.1}%", jf(today, "cache_hit_rate") * 100.0);
    let success_s = format!("{success_rate:.1}");
    let daily_avg_s = format!("日均 {}", money(jf(fc, "daily_avg_usd")));
    let avg_lat_s = format!("{:.1}s", avg_ms / 1000.0);
    let cache7_s = format!("{hit7:.0}%");
    let trend_info = format!(
        "{} 次请求 / {} 次错误 · 输入 {} · 输出 {}",
        err_total,
        err_cnt,
        fmt_tokens(ji(d7, "prompt_tokens")),
        fmt_tokens(ji(d7, "completion_tokens")),
    );
    let lt_tokens_s = fmt_tokens(ji(lt, "total_tokens"));
    let peak_day = js(lt, "peak_day");
    let lt_peak_s = format!(
        "{} ({})",
        fmt_tokens(ji(lt, "peak_day_tokens")),
        if peak_day.len() >= 10 { &peak_day[5..10] } else { &peak_day }
    );
    let lt_streak_s = format!("{} / {} 天", ji(lt, "current_streak"), ji(lt, "max_streak"));
    let rest_info = format!("{http_ms}ms");

    w.ui_in_event_loop(move |ui| {
        let tok = ui.global::<Tok>();
        tok.set_rest_ok(rest_ok);
        tok.set_today_reqs(format!("{total_req}").into());
        tok.set_success_rate(success_rate as f32);
        tok.set_success_str(success_s.into());
        tok.set_t_tokens(t_tokens_s.into());
        tok.set_t_cached(t_cached_s.into());
        tok.set_t_cost(t_cost_s.into());
        tok.set_t_hit(t_hit_s.into());
        tok.set_forecast(proj.into());
        tok.set_daily_avg(daily_avg_s.into());
        tok.set_models(sync_model(tok.get_models(), models));
        tok.set_chans(sync_model(tok.get_chans(), chans));
        tok.set_keys(sync_model(tok.get_keys(), keys));
        tok.set_err_pct(err_pct as f32);
        tok.set_err_str(format!("{err_pct:.1}").into());
        tok.set_avg_lat(avg_lat_s.into());
        tok.set_avg_lat_num((avg_ms / 1000.0) as f32);
        tok.set_cache7(cache7_s.into());
        tok.set_cache7_num(hit7 as f32);
        tok.set_trend_line(trend_line.into());
        tok.set_trend_area(trend_area.into());
        tok.set_trend_line_p(trend_line_p.into());
        tok.set_trend_area_p(trend_area_p.into());
        tok.set_trend_info(trend_info.into());
        tok.set_lt_tokens(lt_tokens_s.into());
        tok.set_lt_peak(lt_peak_s.into());
        tok.set_lt_streak(lt_streak_s.into());
        tok.set_budget(budget.into());
        tok.set_rest_info(rest_info.into());
        if !rest_ok {
            tok.set_gw_state("REST 异常".into());
        }
    })
    .ok();
}

/// WS 长连接：2Hz 吞吐滑窗（UI 由 1s tick 限频落刷）+ 最近一次调用 + stats.updated 刷新信号。
fn spawn_token_ws(w: Weak<App>) {
    std::thread::Builder::new()
        .name("xtb-ws".into())
        .spawn(move || {
            loop {
                match tungstenite::connect(XTB_WS) {
                    Err(e) => {
                        set_ws_ok(&w, false, Some(format!("连接失败: {e}")));
                        std::thread::sleep(Duration::from_secs(3));
                    }
                    Ok((mut socket, _)) => {
                        if let tungstenite::stream::MaybeTlsStream::Plain(s) = socket.get_ref() {
                            let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
                        }
                        set_ws_ok(&w, true, None);
                        loop {
                            match socket.read() {
                                Ok(tungstenite::Message::Text(t)) => {
                                    handle_ws_msg(&w, &t);
                                }
                                Ok(tungstenite::Message::Binary(b)) => {
                                    if let Ok(s) = std::str::from_utf8(&b) {
                                        handle_ws_msg(&w, s);
                                    }
                                }
                                Ok(tungstenite::Message::Close(_)) => {
                                    set_ws_ok(&w, false, Some("被服务端关闭".into()));
                                    break;
                                }
                                Ok(_) => {}
                                Err(tungstenite::Error::Io(e))
                                    if e.kind() == std::io::ErrorKind::WouldBlock
                                        || e.kind() == std::io::ErrorKind::TimedOut =>
                                {
                                    // 读超时：顺带消费刷新请求
                                    if REFRESH_REQUESTED.swap(false, Ordering::Relaxed) {
                                        // 留给 REST 线程处理（它有自己的节流）
                                    }
                                }
                                Err(e) => {
                                    set_ws_ok(&w, false, Some(format!("读取失败: {e}")));
                                    break;
                                }
                            }
                        }
                        std::thread::sleep(Duration::from_secs(3));
                    }
                }
            }
        })
        .expect("xtb-ws 线程启动失败");
}

fn set_ws_ok(w: &Weak<App>, ok: bool, err: Option<String>) {
    w.ui_in_event_loop(move |ui| {
        let tok = ui.global::<Tok>();
        tok.set_ws_ok(ok);
        if ok {
            tok.set_gw_state("正常".into());
        } else if tok.get_rest_ok() {
            tok.set_gw_state("WS 断开".into());
        }
        if let Some(e) = err {
            tok.set_last_error(e.into());
        } else {
            tok.set_last_error("".into());
        }
    })
    .ok();
}

fn handle_ws_msg(w: &Weak<App>, text: &str) {
    let Ok(v) = serde_json::from_str::<Value>(text) else { return };
    match v.get("type").and_then(|t| t.as_str()).unwrap_or("") {
        "stats.throughput" => {
            let p = v.get("payload").cloned().unwrap_or(json!({}));
            let val = jf(&p, "tokens_per_sec") as f32;
            let streams = ji(&p, "active_streams") as i32;
            {
                let mut wnd = TPS_WIN.lock().unwrap_or_else(|p| p.into_inner());
                wnd.push_back(val);
                while wnd.len() > TPS_POINTS {
                    wnd.pop_front();
                }
            }
            TPS_STREAMS.store(streams, Ordering::Relaxed);
            TPS_SEQ.fetch_add(1, Ordering::Relaxed);
            // 不在这里刷 UI：交给 tick_clock 每秒统一落（否则 2Hz 消息持续喂渲染循环）
        }
        "request.completed" => {
            let p = v.get("payload").cloned().unwrap_or(json!({}));
            let cost = jf(&p, "cost_usd");
            // 币种/汇率不在 WS 事件里，用默认汇率展示（REST 轮询会带准确币种）
            let money = format!("¥{:.4}", cost * 7.2);
            let last = format!(
                "{} · {} · {} · {} tokens · {} · {}s",
                js(&p, "model"),
                js(&p, "channel_name"),
                js(&p, "key_name"),
                fmt_tokens(ji(&p, "total_tokens")),
                money,
                jf(&p, "duration_ms") / 1000.0,
            );
            w.ui_in_event_loop(move |ui| {
                ui.global::<Tok>().set_last_req(last.into());
            })
            .ok();
        }
        "stats.updated" => {
            REFRESH_REQUESTED.store(true, Ordering::Relaxed);
        }
        _ => {}
    }
}

// ────────────────────────── demo 模式（macOS 预览） ──────────────────────────

fn spawn_demo(w: Weak<App>) {
    // 设置页「系统」卡的静态信息（预览用，真机由 /system/info 填充）
    apply_sys_info(
        &w,
        &json!({
            "os_pretty": "Ubuntu 26.04 LTS",
            "kernel": "7.1.0-rc1-sdm845-otg",
            "model": "Xiaomi Mi MIX 3",
        }),
    );
    // 系统侧：每 2s 生成一份合成 overview
    {
        let w = w.clone();
        std::thread::spawn(move || {
            let mut t = 0f64;
            loop {
                let cpu = 28.0 + 22.0 * (t * 0.9).sin() + 6.0 * (t * 3.1).sin();
                let cores: Vec<Value> = (0..8)
                    .map(|i| {
                        json!({
                            "id": i,
                            "usage": (cpu * (0.6 + 0.1 * i as f64)).clamp(1.0, 99.0),
                            "frequency_mhz": (1400.0 + 1200.0 * (t * 0.4 + i as f64).sin()) as i64,
                        })
                    })
                    .collect();
                let thermal: Vec<Value> = ["cpu0", "cpu4", "gpu-top", "qcom-battery", "cpu7", "gpu-bottom"]
                    .iter()
                    .enumerate()
                    .map(|(i, n)| {
                        json!({
                            "name": format!("{n}-thermal"),
                            "temp_celsius": 38.0 + 12.0 * (t * 0.5 + i as f64 * 0.7).sin(),
                        })
                    })
                    .collect();
                let net_rx = 300_000.0 * (1.0 + (t * 1.3).sin()).max(0.1);
                let ov = json!({
                    "cpu": {"overall_usage": cpu, "cores": cores},
                    "memory": {"usage_percent": 61.0 + 5.0 * (t * 0.3).sin(), "used_mb": 3780, "total_mb": 5888,
                               "available_mb": 1980, "swap_used_mb": 120, "swap_total_mb": 2048},
                    "thermal": thermal,
                    "battery": {"capacity": 43, "display_capacity_pct": 43, "status": "Discharging",
                                "charge_source": "none", "charge_label": "未充电",
                                "voltage_v": 3.92, "current_ma": -812.0, "power_w": 3.18,
                                "temp_celsius": 31.5, "time_left_min": 386,
                                "effective_max_pct": 99, "health_percent": 65.5,
                                "capacity_mah": 1780.0, "is_degraded": true, "at_charge_limit": false},
                    "network": [{"name": "wlan0", "is_up": true, "ip_addresses": ["192.168.31.23"],
                                 "rx_bytes": (t * 900_000.0) as u64, "tx_bytes": (t * 120_000.0) as u64}],
                    "mihomo": {"available": true, "tun_enabled": true, "mode": "rule",
                               "root_group": "Proxy", "active_group": "自动选择",
                               "selection": "auto", "selection_label": "自动选择",
                               "active_proxy": "🇸🇬 新加坡 01 · iec.cloudflare.com", "connection_count": 18,
                               "download_total": 1024.0*1024.0*1024.0*31.0, "upload_total": 1024.0*1024.0*512.0},
                    "process_count": 239,
                    "uptime": 86_400 * 3 + 52_000,
                    "load_avg": [cpu / 40.0, cpu / 55.0, cpu / 70.0],
                    "timestamp": chrono::Utc::now().timestamp(),
                });
                let rx = net_rx * (0.9 + 0.2 * (t * 2.2).sin());
                let tx = 40_000.0 + 30_000.0 * (t * 1.7).sin();
                let hist = demo_hist(t, 1.0);
                let mem_hist = demo_hist(t * 0.4, 0.12);
                apply_overview(&w, &ov, "192.168.31.23", rx, tx, &hist, &mem_hist);

                let hw = json!({
                    "gpu": {"cur_freq_mhz": (305.0 + 500.0 * (t * 0.8).sin().abs()) as i64,
                            "min_freq_mhz": 305, "max_freq_mhz": 845, "governor": "schedutil", "suspended": false},
                    "charging": {"charger_online": false, "charge_source": "none", "charge_label": "未充电",
                                 "wireless_charging": false, "protocol_label": "", "charger_voltage_uv": 0,
                                 "charger_current_ua": 0, "current_max_ua": 1_500_000},
                    "brightness": {"percent": 42},
                });
                apply_hardware(&w, &hw);
                apply_disk(
                    &w,
                    &json!([{"mount": "/", "usage_percent": 62.4, "used_mb": 45_600,
                                        "total_mb": 96_000, "fstype": "ext4", "inode_percent": 4.1}]),
                );
                apply_wifi(
                    &w,
                    &json!({"connected": true, "ssid": "Home-5G", "signal_dbm": -52,
                                       "band": "5GHz", "channel": 44, "bitrate": "866.7 Mbit/s"}),
                );
                apply_bluetooth(
                    &w,
                    &json!({"powered": true, "devices": [
                        {"address": "AA:BB:CC:DD:EE:FF", "name": "小米手环", "paired": true, "connected": true},
                    ]}),
                );
                apply_gps(
                    &w,
                    &json!({"enabled": true, "gpsd": true, "mode": 3,
                            "lat": 34.3432, "lon": 108.9643, "alt": 424.0}),
                );
                apply_process(
                    &w,
                    &json!([
                        {"pid": 812, "name": "xtokenhub", "cpu_usage": 23.4, "memory_mb": 412},
                        {"pid": 331, "name": "mihomo", "cpu_usage": 8.1, "memory_mb": 188},
                        {"pid": 1, "name": "init", "cpu_usage": 0.1, "memory_mb": 12},
                        {"pid": 902, "name": "device-monitor-server", "cpu_usage": 3.2, "memory_mb": 96},
                        {"pid": 77, "name": "slint-panel", "cpu_usage": 6.5, "memory_mb": 132},
                    ]),
                );
                apply_services(&w);
                apply_alerts(
                    &w,
                    &json!([
                        {"level": "warning", "title": "内存偏高", "message": "使用率 71% 超过阈值 70%", "timestamp": chrono::Utc::now().timestamp() - 600},
                    ]),
                );
                t += 2.0;
                std::thread::sleep(Duration::from_secs(2));
            }
        });
    }
    // Token 侧：合成 REST 数据 + 模拟 2Hz 吞吐
    {
        let w = w.clone();
        std::thread::spawn(move || {
            loop {
                let models = json!([
                    {"name": "glm-4.7-plus", "requests": 1284, "total_tokens": 3_842_100, "cost_usd": 4.83},
                    {"name": "claude-sonnet-4-6", "requests": 642, "total_tokens": 2_105_400, "cost_usd": 12.94},
                    {"name": "deepseek-v4", "requests": 388, "total_tokens": 988_200, "cost_usd": 0.41},
                    {"name": "qwen3.5-max", "requests": 201, "total_tokens": 512_800, "cost_usd": 0.62},
                    {"name": "gemini-3-flash", "requests": 96, "total_tokens": 180_400, "cost_usd": 0.12},
                ]);
                let chans = json!([
                    {"name": "bigmodel 官方", "requests": 1284, "avg_ms": 1820.0, "cost_usd": 4.83},
                    {"name": "cc.ovicm.us", "requests": 642, "avg_ms": 4310.0, "cost_usd": 12.94},
                    {"name": "deepseek 官方", "requests": 388, "avg_ms": 940.0, "cost_usd": 0.41},
                    {"name": "aliyun dashscope", "requests": 201, "avg_ms": 11_200.0, "cost_usd": 0.62},
                ]);
                let keys = json!([
                    {"name": "macbook-claude-code", "requests": 1102, "cost_usd": 11.2},
                    {"name": "home-assistant", "requests": 903, "cost_usd": 3.1},
                    {"name": "openclaw-bot", "requests": 406, "cost_usd": 2.4},
                    {"name": "ci-pipeline", "requests": 200, "cost_usd": 0.6},
                ]);
                let trend = Value::Array(
                    (0..7)
                        .map(|i| json!({"requests": (600.0 + 380.0 * (i as f64 * 1.1).sin().abs()) as i64}))
                        .collect(),
                );
                apply_token(
                    &w,
                    Some(&json!({"total_requests": 183, "success_requests": 181, "total_tokens": 812_400,
                                 "cached_tokens": 402_100, "cost_usd": 2.16, "cache_hit_rate": 0.495})),
                    Some(&json!({"total_requests": 2611, "error_requests": 47, "avg_duration_ms": 3180.0,
                                 "cache_hit_rate": 0.61, "prompt_tokens": 4_120_000, "completion_tokens": 1_820_000})),
                    Some(&trend),
                    Some(&models),
                    Some(&chans),
                    Some(&keys),
                    Some(&json!({"total_tokens": 38_420_000, "peak_day_tokens": 4_210_000,
                                 "peak_day": "2026-09-23", "current_streak": 41, "max_streak": 58})),
                    Some(&json!({"projected_usd": 2.84, "daily_avg_usd": 2.31})),
                    Some(&json!({"display_currency": "CNY", "usd_cny_rate": 7.19, "monthly_budget_usd": 200.0})),
                    Some(&json!({"items": [
                        {"channel_name": "bigmodel 官方", "balance": {"currency": "CNY", "total": 186.4}},
                        {"channel_name": "cc.ovicm.us", "balance": {"currency": "USD", "total": 23.7}},
                    ]})),
                    Some(&json!({"items": [
                        {"id": 1, "name": "bigmodel 官方", "provider": "", "status": 1},
                        {"id": 2, "name": "cc.ovicm.us", "provider": "", "status": 1},
                    ]})),
                    true,
                    42,
                );
                set_ws_ok(&w, true, None);
                std::thread::sleep(Duration::from_secs(15));
            }
        });
    }
    {
        let w = w.clone();
        std::thread::spawn(move || {
            let mut tps: VecDeque<f32> = VecDeque::new();
            let mut t = 0f64;
            loop {
                let burst = (t % 40.0 < 12.0) as i32;
                let v = if burst == 1 { (30.0 + 25.0 * (t * 2.7).sin()).max(2.0) as f32 } else { 0.0 };
                tps.push_back(v);
                while tps.len() > TPS_POINTS {
                    tps.pop_front();
                }
                let vals: Vec<f32> = tps.iter().copied().collect();
                let (line, area) = polyline(&vals, TPS_W, TPS_H, "");
                let (line_p, area_p) = polyline(&vals, TPS_W_P, TPS_H_P, "");
                let (line_s, area_s) = polyline(&vals, TPS_W_S, TPS_H, "");
                let cur = v;
                let streams = if burst == 1 { 2 } else { 0 };
                let last = "glm-4.7-plus · bigmodel 官方 · macbook-claude-code · 1.2万 tokens · ¥2.8140 · 6.4s";
                w.ui_in_event_loop(move |ui| {
                    let tok = ui.global::<Tok>();
                    tok.set_tps(cur);
                    tok.set_tps_str(format!("{cur:.0}").into());
                    tok.set_streams(streams);
                    tok.set_tps_line(line.into());
                    tok.set_tps_area(area.into());
                    tok.set_tps_line_p(line_p.into());
                    tok.set_tps_area_p(area_p.into());
                    tok.set_tps_line_s(line_s.into());
                    tok.set_tps_area_s(area_s.into());
                    tok.set_last_req(last.into());
                })
                .ok();
                t += 0.5;
                std::thread::sleep(Duration::from_millis(500));
            }
        });
    }
    // demo 天气
    {
        let w = w.clone();
        std::thread::spawn(move || {
            loop {
                w.ui_in_event_loop(|ui| {
                    let clk = ui.global::<Clk>();
                    clk.set_w_ok(true);
                    clk.set_w_temp_c(21.9);
                    clk.set_w_temp("22".into());
                    clk.set_w_desc("多云".into());
                    clk.set_w_wet(false);
                    clk.set_w_feels("体感 20°".into());
                    clk.set_w_wind("东南 3.2 m/s".into());
                    clk.set_w_range("今日 17~27°C · 降水概率 10%".into());
                    clk.set_w_extra("湿度 52% · 降水 0.0mm · 日出 06:28 · 日落 18:52".into());
                    clk.set_w_note("西安 · Open-Meteo".into());
                })
                .ok();
                std::thread::sleep(Duration::from_secs(900));
            }
        });
    }
}

fn demo_hist(t: f64, amp: f64) -> Vec<f32> {
    (0..HIST_BARS)
        .map(|i| {
            let x = t + i as f64 * 0.35;
            (50.0 + 45.0 * (x * 0.9).sin() * amp).clamp(2.0, 100.0) as f32
        })
        .collect()
}

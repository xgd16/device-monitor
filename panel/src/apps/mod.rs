//! 抽屉 App 框架：统一接口、注册表与公共生命周期。
//!
//! 新增一个 App 只需两步：
//! 1. 在 `src/apps/<id>/` 中实现 [`PanelApp`]，并导出唯一入口 `pub(super) static APP`；
//! 2. 在下方 [`REGISTRY`] 中追加 `&<id>::APP`（顺序即功能抽屉宫格顺序）。
//!
//! 元数据（抽屉宫格）、初始化回调、演示直达参数（`--<id>`）、熄屏强制关闭、
//! 功能抽屉启动、公共软键盘与物理键盘分发都由本模块统一处理。
//! Slint 侧每个 App 的视图与全局声明放在 `panel/ui/apps/`，并在 `apps/host.slint` 挂载。

use slint::{ComponentHandle, SharedString, Weak};

use crate::{App, AppHub, Launcher, LauncherApp};

mod files;
mod launcher;
mod settings;
mod terminal;

/// 功能抽屉里一个 App 的展示元数据。
#[derive(Clone, Copy, Debug)]
pub(crate) struct AppMeta {
    pub id: &'static str,
    pub title: &'static str,
    pub subtitle: &'static str,
    pub icon: &'static str,
    pub tone: &'static str,
    pub enabled: bool,
}

impl AppMeta {
    const fn new(id: &'static str, title: &'static str, subtitle: &'static str, icon: &'static str) -> Self {
        Self { id, title, subtitle, icon, tone: "ink", enabled: true }
    }

    fn to_launcher(self) -> LauncherApp {
        LauncherApp {
            id: self.id.into(),
            title: self.title.into(),
            subtitle: self.subtitle.into(),
            icon: self.icon.into(),
            tone: self.tone.into(),
            enabled: self.enabled,
        }
    }
}

/// 单个抽屉 App 的统一接口。
pub(crate) trait PanelApp: Sync {
    /// 功能抽屉元数据（`id` 同时用于 `--demo --<id>` 直达与日志）。
    fn meta(&self) -> AppMeta;
    /// 绑定 Slint 回调；进程启动时由 [`init`] 调用一次。
    fn init(&self, app: &App, weak: Weak<App>, demo: bool);
    /// App 当前是否打开（各 App 的 Slint 全局 `visible`）。
    fn is_open(&self, ui: &App) -> bool;
    /// 打开 App（抽屉点击 / 演示直达）；具体行为由各 App 执行。
    fn open(&self, ui: &App);
    /// 熄屏等外部强制收回。
    fn force_close(&self, ui: &App);
    /// 公共软键盘按键分发；返回 `true` 表示已消费。
    fn on_soft_key(&self, _ui: &App, _key: &str, _ctrl: bool, _alt: bool, _shift: bool) -> bool {
        false
    }
    /// 物理键盘按键（仅 App 打开时由 `AppHub.hardware-key` 转发）。
    fn on_hardware_key(&self, _ui: &App, _text: &str, _ctrl: bool, _alt: bool) {}
}

/// 所有抽屉 App 的注册表；顺序即功能抽屉宫格顺序。
static REGISTRY: &[&dyn PanelApp] = &[&settings::APP, &terminal::APP, &files::APP];

/// 全部已注册 App（只读）。
pub(crate) fn registry() -> &'static [&'static dyn PanelApp] {
    REGISTRY
}

/// 按 id 打开 App；未知 id 返回 `false`。
pub(crate) fn open_by_id(ui: &App, id: &str) -> bool {
    let Some(entry) = REGISTRY.iter().find(|app| app.meta().id == id) else {
        return false;
    };
    entry.open(ui);
    true
}

/// 熄屏等场景：强制关闭所有打开中的 App。
pub(crate) fn force_close_all(ui: &App) {
    for entry in REGISTRY {
        if entry.is_open(ui) {
            entry.force_close(ui);
        }
    }
}

/// 公共软键盘语义键分发：打开中的 App 依次处理，首个消费即停止。
pub(crate) fn dispatch_soft_key(w: &Weak<App>, key: &str, ctrl: bool, alt: bool, shift: bool) {
    let Some(ui) = w.upgrade() else { return };
    for entry in REGISTRY {
        if entry.is_open(&ui) && entry.on_soft_key(&ui, key, ctrl, alt, shift) {
            return;
        }
    }
}

/// 初始化全部抽屉 App、功能抽屉与物理键盘转发。
pub(crate) fn init(app: &App, weak: Weak<App>, demo: bool) {
    for entry in REGISTRY {
        entry.init(app, weak.clone(), demo);
    }
    launcher::init(app, weak.clone(), demo);

    // 物理键盘统一入口：app.slint 只调一次 AppHub.hardware-key，这里按打开中的 App 分发
    {
        let w = weak.clone();
        app.global::<AppHub>().on_hardware_key(move |text: SharedString, ctrl: bool, alt: bool| {
            let Some(ui) = w.upgrade() else { return };
            for entry in REGISTRY {
                if entry.is_open(&ui) {
                    entry.on_hardware_key(&ui, text.as_str(), ctrl, alt);
                }
            }
        });
    }

    // 演示预览辅助：`--<app-id>` 直接打开对应 App，`--launcher` 打开功能抽屉
    if demo {
        let args: Vec<String> = std::env::args().collect();
        let wants = |flag: &str| args.iter().any(|a| a.as_str() == flag);
        if wants("--launcher") {
            app.global::<Launcher>().set_visible(true);
        }
        for entry in REGISTRY {
            if wants(&format!("--{}", entry.meta().id)) {
                entry.open(app);
            }
        }
    }
}

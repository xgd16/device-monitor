//! 底部上滑「功能」抽屉：App 注册表 + 点击分发。
//!
//! 扩展约定：
//! - 功能元数据维护在 Rust 侧，通过 `Launcher.apps`（[`LauncherApp`] 模型）下发；
//! - 所有功能点击都收敛到 `Launcher.launch-app(id)`，在这里按 id 分发；
//! - `launcher.slint` 只负责抽屉壳、宫格与点击，不感知具体功能。
//!
//! 第一个 App 是设置（`settings`），点击后收起抽屉并打开设置 App（`SettingsApp`）。
//! 后续新增功能只需往 `registry()` 加一项并在 `on_launch_app` 里接上分发。

use slint::{ComponentHandle, ModelRc, VecModel, Weak};

use crate::runtime::{begin_ui_transition, tracing_or_log};
use crate::{App, FilesApp, Launcher, LauncherApp, SettingsApp, Terminal};

fn registry() -> Vec<LauncherApp> {
    vec![
        LauncherApp {
            id: "settings".into(),
            title: "设置".into(),
            subtitle: "显示 · 网络 · 系统".into(),
            icon: "settings".into(),
            tone: "ink".into(),
            enabled: true,
        },
        LauncherApp {
            id: "terminal".into(),
            title: "终端".into(),
            subtitle: "本机 Shell · root PTY".into(),
            icon: "terminal".into(),
            tone: "ink".into(),
            enabled: true,
        },
        LauncherApp {
            id: "files".into(),
            title: "文件".into(),
            subtitle: "本机存储 · 浏览管理".into(),
            icon: "files".into(),
            tone: "ink".into(),
            enabled: true,
        },
    ]
}

/// 注册功能抽屉的 UI 回调与 App 列表。
pub fn init(app: &App, weak: Weak<App>, _demo: bool) {
    app.global::<Launcher>().set_apps(ModelRc::new(VecModel::from(registry())));

    {
        let w = weak.clone();
        app.global::<Launcher>().on_visibility_changed(move || {
            if let Some(ui) = w.upgrade() {
                let open = ui.global::<Launcher>().get_visible();
                tracing_or_log(&format!("功能抽屉 → {}", if open { "打开" } else { "关闭" }));
            }
            // 抽屉滑入/滑出期间挂起后台 UI 更新，避免撞动画掉帧。
            begin_ui_transition(&w);
        });
    }
    app.global::<Launcher>().on_launch_app(move |id| {
        tracing_or_log(&format!("功能抽屉 → 启动 App：{id}"));
        let w = weak.clone();
        if let Some(ui) = w.upgrade() {
            // 收紧抽屉后立即打开 App：设置层在抽屉之上淡入，抽屉在其下收起。
            ui.global::<Launcher>().set_visible(false);
            match id.as_str() {
                "settings" => {
                    ui.global::<SettingsApp>().invoke_open();
                }
                "terminal" => {
                    ui.global::<Terminal>().invoke_open();
                }
                "files" => {
                    ui.global::<FilesApp>().invoke_open();
                }
                other => {
                    tracing_or_log(&format!("功能抽屉 → 未知 App：{other}"));
                }
            }
            begin_ui_transition(&w);
        }
    });
}

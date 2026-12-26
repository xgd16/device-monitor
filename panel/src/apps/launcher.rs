//! 底部上滑「功能」抽屉：App 宫格与启动分发。
//!
//! 宫格元数据来自 [`super::registry`]（每个 App 的 [`super::PanelApp::meta`]），
//! 点击统一走 [`super::open_by_id`]；这里不感知任何具体 App。
//! `launcher.slint` 只负责抽屉壳、宫格渲染与点击回调。

use slint::{ComponentHandle, ModelRc, VecModel, Weak};

use crate::runtime::{begin_ui_transition, tracing_or_log};
use crate::{App, Launcher, LauncherApp};

/// 注册功能抽屉的 UI 回调与 App 列表。
pub fn init(app: &App, weak: Weak<App>, _demo: bool) {
    let apps: Vec<LauncherApp> = super::registry().iter().map(|entry| entry.meta().to_launcher()).collect();
    app.global::<Launcher>().set_apps(ModelRc::new(VecModel::from(apps)));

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
            ui.global::<Launcher>().set_visible(false);
            if !super::open_by_id(&ui, id.as_str()) {
                tracing_or_log(&format!("功能抽屉 → 未知 App：{id}"));
            }
            begin_ui_transition(&w);
        }
    });
}

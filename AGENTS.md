# device-monitor

Mi Mix 3 设备监控系统

## 物理屏（本机屏）仪表
- `panel/`（Slint 1.18 + Skia Vulkan GPU 渲染，linuxkms 直驱 DRM + libinput 触摸，固定竖屏），是**唯一**物理屏显示
- 启动链路：`device-monitor-launcher.sh`（API 常驻 + 面板异常退出 5 秒自动重拉）
- 旧 DRM 直绘（`src/screen/`）与字符 TUI（`src/tui/`）渲染器已于 2026-09-27 移除
- 公共自绘键盘（`panel/ui/keyboard.slint` 渲染 + `panel/src/keyboard.rs` 控制器，终端 / WiFi 密码框 / 文件管理输入共用）：数据驱动布局（terminal / password / input 三套变体）、统一指针层滑出取消、长按连发（退格/Delete/方向键 350ms 后 55ms/次）、长按候选弹层（字母/标点/数字拖选）、Shift 单点一次大写 / 长按大写锁、Ctrl/Alt 粘滞可叠加、Fn 层 F1–F12、按下即轻震（`haptic.rs`）；修改键盘布局/交互只改这两个文件，勿在页面里各写一套
- 底栏向上滑可拉出「功能抽屉」App 宫格（框架：`panel/ui/apps/launcher.slint` + `panel/ui/apps/host.slint` + `panel/src/apps/launcher.rs`；统一接口与注册表：`panel/src/apps/mod.rs` 的 `PanelApp` + `REGISTRY`）：
  - 新增 App 只需在 `panel/src/apps/<id>/` 实现 `PanelApp`（唯一入口 `APP`）并加入 `REGISTRY`；Slint 视图与数据全局放 `panel/ui/apps/` 并在 `apps/host.slint` 挂载；抽屉元数据、初始化、`--<id>` 演示直达、熄屏强制关闭、软/硬键盘分发均由框架统一处理
  - 第一个 App「设置」（`panel/ui/apps/settings.slint` + `panel/src/apps/settings/mod.rs`）：显示与外观（亮度/主题/屏幕反转确认）、网络与连接（WiFi 管理/代理节点/蓝牙设备管理/GPS 详情）、系统（采集间隔/系统信息）、电源；主界面横向翻页仅 3 页（系统监控 / Token 用量 / 时钟）
  - 第二个 App「终端」（`panel/ui/apps/terminal.slint` + `panel/src/apps/terminal/{mod,parser}.rs`）：面板进程内直接开本机 PTY（不经 `/ws/terminal`），root login shell、自研 VT 解析器、1000 行回滚、公共键盘（顶排控制键 + 底排快捷条 + Fn 层）、物理键盘映射；退出/熄屏结束会话
  - 第三个 App「文件」（`panel/ui/apps/files-{data,app,preview}.slint` + `panel/src/apps/files/{mod,api,demo,highlight,ops}.rs`）：本机文件浏览/排序/搜索、复制/移动/删除/重命名/新建、压缩/解压、预览（文本/图片/十六进制/信息卡）、文本编辑
- macOS 预览面板：`cargo run -p device-monitor-panel -- --demo`（`--page N` 直达某页；`--launcher` / `--<app-id>` 如 `--settings` / `--terminal` / `--files` 直达对应入口）
- 日志：`journalctl -u device-monitor -f`；GPU 面板 `panel.log`，服务端 `api.log`

## 配置存储
- 运行时设置与少量持久状态统一存 `device_monitor.db` 的 `settings(key, value, updated_at)` 表（crate `settings/`），不再使用零散 `*.txt`
- 服务端、物理屏面板、启动器共用 `settings` 表；旧版 `refresh_secs.txt` / `panel-*.txt` / `battery_*.txt` 首次启动自动导入并删除；横屏相关的 `rotation.txt` / `panel-orientation.txt` 直接清理
- 查看/修改：`target/release/device-monitor-config list`、`get KEY`、`set KEY VALUE`（启动器用 `effective-rotation` 读屏幕反转，返回 0/180）

## Tech Stack
- Rust (Axum 0.8, Tokio, rusqlite bundled, serde)
- 物理屏 GPU 面板：Slint 1.18 + Skia Vulkan（wgpu / freedreno）+ linuxkms/libinput（固定竖屏）
- React 19 + TypeScript + Vite + HeroUI v3 + Tailwind CSS 4

## Commands
- Build backend: `cargo build --release`
- Build frontend: `cd device-monitor-web && pnpm build`
- Deploy: `sudo systemctl restart device-monitor`
- Logs: `journalctl -u device-monitor -f`（面板 `panel.log`、服务 `api.log`）

## Code Quality
- Rust: `cargo fmt && cargo clippy -- -D warnings`
- Frontend: `npx prettier --check src/` and `npx eslint src/`
- OpenCode rules: `.opencode/rules/`

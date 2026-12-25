# device-monitor

Mi Mix 3 设备监控系统

## 物理屏（本机屏）仪表
- `panel/`（Slint 1.18 + Skia Vulkan GPU 渲染，linuxkms 直驱 DRM + libinput 触摸，固定竖屏），是**唯一**物理屏显示
- 启动链路：`device-monitor-launcher.sh`（API 常驻 + 面板异常退出 5 秒自动重拉）
- 旧 DRM 直绘（`src/screen/`）与字符 TUI（`src/tui/`）渲染器已于 2026-09-27 移除
- macOS 预览面板：`cargo run -p device-monitor-panel -- --demo`（`--page N` 直达某页）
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

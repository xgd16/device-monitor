# 架构与工程规范

本文件描述 device-monitor 的模块分层、依赖方向与质量门禁，作为后续改动的约束。

## 仓库结构

```
.
├── src/                  # device-monitor-server 库（Rust）
│   ├── lib.rs            # 服务装配：配置、路由、后台采集与持久化循环
│   ├── main.rs           # 二进制入口（仅调用 device_monitor_server::run）
│   ├── api/              # Axum REST 处理器（每类资源一个模块）
│   ├── collector/        # /proc /sys / 外部命令采集与硬件控制
│   ├── store/            # SQLite 持久化（指标 + 告警）
│   ├── ws/               # WebSocket：实时推送 + Web 终端
│   ├── alert/            # 告警引擎
│   └── nfc/              # NFC 控制器、NDEF、卡模拟
├── settings/             # 共享设置库：SQLite settings 表 + typed getter
│   └── src/lib.rs        # SettingsError + Settings + 进程级单例
├── panel/                # 物理屏 GPU 面板（Slint + Skia Vulkan）
│   └── src/
│       ├── lib.rs        # 面板库入口与公共门面
│       ├── main.rs       # 二进制入口（仅调用 device_monitor_panel::run）
│       ├── app.rs        # 启动装配、环境变量/主题/事件回调注册
│       ├── config.rs     # 端点、几何与设备常量
│       ├── api.rs        # 统一 HTTP 客户端 + ApiError + 信封解析
│       ├── runtime.rs    # UI 事件循环闸门、屏幕状态、模型 diff、日志、线程工具
│       ├── startup.rs    # 屏幕反转的 splash / 触摸矩阵过渡
│       ├── clock.rs      # 时钟页、天气、太阳/世界时钟
│       ├── poll.rs       # 系统/Token 轮询与 Slint 数据映射
│       ├── format.rs     # 展示格式化与图表路径
│       ├── demo.rs       # macOS 预览合成数据
│       └── ...           # wifi / vpn / settings_app / terminal / keyboard / launcher / haptic
├── panel/ui/             # Slint 组件与设计规范（PANEL-DESIGN.md）
├── device-monitor-web/   # React 19 + TypeScript + Vite + HeroUI 前端
└── .github/workflows/    # CI 门禁（fmt / clippy / test / prettier / eslint / build）
```

## 分层与依赖方向

- **server**：`api` / `ws` 依赖 `collector`、`store`、`alert`、`settings`；`collector` 只依赖 `settings` 与系统接口；`store` 只依赖 SQLite。入口逻辑收敛在 `lib.rs::run`，`main.rs` 只负责错误退出码。
- **panel**：`app` 负责装配；功能模块只通过 `api` 访问本机 HTTP、通过 `runtime` 与 UI 事件循环交互、通过 `config` 读取常量；`format` / `clock` / `api` 中的纯逻辑不依赖 Slint 生命周期，便于单测。
- **settings**：对外暴露 `Settings` 与 `SettingsError`（`thiserror`），调用方通过 `Display`/`?` 处理错误，不再返回裸 `String`。
- **前端**：页面状态与网络差分在 Zustand store 中完成；组件只做展示与事件；API 调用集中在 `src/api/`。

## 错误处理与日志

- Rust 服务端入口使用 `anyhow::Result` 传播初始化错误；库级错误使用 `thiserror`（如 `SettingsError`、`ApiError`）。
- 禁止生产代码使用 `unwrap()` / `expect()` / `panic!()`；锁中毒使用 `unwrap_or_else(|e| e.into_inner())` 恢复。
- 日志统一使用 `tracing`（面板经 `tracing-subscriber` 输出到 stderr / journald）；仅二进制协议输出（splash 交接信号、启动失败兜底）保留 `eprintln!`。

## 质量门禁

本地与 CI 都必须通过：

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

cd device-monitor-web
npx prettier --check src/
npx eslint src/
pnpm build
```

## 约定

- 新增 panel 功能模块：在 `panel/src/config.rs` 放常量，HTTP 走 `api.rs`，UI 回调注册放模块 `init`，线程使用 `runtime::spawn_named`，日志使用 `tracing` / `tracing_or_log`。
- 新增 server API：在 `src/api/` 新建或扩展模块，返回统一 `{code, data}` / `{code, error}` 信封，并在 `lib.rs::run` 注册路由。
- 新增前端页面/组件：遵循 `.opencode/rules/react-standards.md`，保持 ESLint（含 React 19 hooks 规则）与 Prettier 零告警。

# Device Monitor

面向嵌入式 Linux 设备（Android 手机、开发板等）的**系统监控与硬件控制平台**。

项目由一个 **Rust 后端**（REST API / WebSocket / SQLite / 告警引擎）、一块 **物理屏 GPU 面板**（Slint + Skia Vulkan，直驱 KMS）和一个 **React Web 前端**组成，提供实时指标采集、历史趋势、硬件外设控制、NFC 读写与卡模拟、mihomo 代理管理、Web 终端、文件管理以及可扩展的物理屏 App 框架。

> 仓库：[github.com/xgd16/device-monitor](https://github.com/xgd16/device-monitor)

## 目录

- [核心特性](#核心特性)
- [系统架构](#系统架构)
- [技术栈](#技术栈)
- [项目结构](#项目结构)
- [环境与依赖](#环境与依赖)
- [快速开始](#快速开始)
- [物理屏面板](#物理屏面板)
- [部署与运维](#部署与运维)
- [API 参考](#api-参考)
- [WebSocket 协议](#websocket-协议)
- [数据存储](#数据存储)
- [配置参考](#配置参考)
- [开发与质量门禁](#开发与质量门禁)
- [常见问题](#常见问题)
- [安全说明与许可证](#安全说明与许可证)

---

## 核心特性

### 系统监控

| 模块 | 能力 |
|------|------|
| CPU | 总体与各核心使用率、频率、governor、负载均值、历史曲线 |
| 内存 | 物理内存 / Swap 用量与使用率 |
| 磁盘 | 分区容量、inode、I/O 统计、设备类型 |
| 温度 | 遍历 `/sys/class/thermal` 全部传感器 |
| 电池 | 电量、充放电状态、电压/电流/功率/温度、预估剩余时间；USB / 无线 / 未充电三态；充电协议（USB PD / QC 3.0 / DCP 等）；学习实际充电上限并计算健康度 |
| 网络 | 网卡状态、IP、累计流量与实时速率；WiFi / 蓝牙详情；GPS 开关与定位状态；热点（`perseus-hotspot`）开关、状态与客户端租约 |
| 代理（mihomo） | 控制器状态、版本、模式、TUN、当前节点与链路、选择方式、连接数、累计流量、订阅更新时间；物理屏可切换运行模式与节点、一键测试全组延迟 |
| AI 网关 | XTokenHub 服务状态（`systemctl is-active xtokenhub`） |
| 进程 | 进程列表、详情查看、发送信号终止进程 |
| 日志 | 读取系统日志并支持关键字/级别过滤 |
| 告警 | CPU 高温、内存过高、低电量、电池高温、XTokenHub 离线自动告警并持久化 |

### 硬件控制

| 功能 | 实现方式 |
|------|----------|
| 手电筒（白/黄 LED） | sysfs `/sys/class/leds/*:flash/brightness` |
| 前置闪光灯 | sysfs `/sys/class/leds/front-flash/`（`brightness` 常亮，`flash_brightness` + `flash_timeout` + `flash_strobe` 单次闪光） |
| 屏幕亮度 | sysfs 背光节点 |
| 屏幕开关 | sysfs `bl_power`（熄屏时同步停触摸与面板渲染） |
| 状态 LED | sysfs `/sys/class/leds/white:status/brightness`；支持开关、亮度与 CPU 使用率联动 |
| 充电电流上限 | sysfs `current_max`，按当前来源限幅（USB ≤ 3.6A / 无线 ≤ 2A） |
| 充电模式 | 仅供电不充电 / 正常充电 |
| GPU 频率上限 | sysfs GPU devfreq 节点 |
| WiFi 省电 | `iw dev <iface> set power_save` |
| 扬声器 | 音量 / 静音 / 测试音（优先用户态 PipeWire-pulse 的 `perseus_speaker`，套接字 `/run/user/1000/pulse/native`，回退旧 `/run/pulse/native` 与 ALSA） |
| 振动 | 外部 `vibrate` 命令（支持多段模式）；`test_vibrate.rs` 为 ioctl 版测试工具 |
| 释放内存 | `sync` + `/proc/sys/vm/drop_caches`（需 root） |
| mihomo 订阅更新 | 执行 `MIHOMO_FETCH_SUB_SCRIPT`（默认 `/home/user/code/fetch_sub.py`） |

### NFC

Web 端「NFC」页调用设备 NFC 控制器（Mi Mix 3 为 NXP PN80T，i2c `3-0028`）：

| 能力 | 实现方式 | 状态 |
|------|----------|------|
| 控制器状态 / 上电下电 | 内核 NFC generic netlink（`/sys/class/nfc/nfc0`，`NFC_CMD_GET_DEVICE` / `DEV_UP` / `DEV_DOWN`） | 支持 |
| 轮询发现卡片 | `NFC_CMD_START_POLL` + `events` 多播（`TARGETS_FOUND` / `TARGET_LOST`），`NFC_CMD_GET_TARGET` 取 UID/ATQA/SAK/ATS | 支持 |
| 读卡（NDEF / 原始页） | `AF_NFC` 原始帧 socket；Type 2（NTAG/Ultralight）按 CC+TLV 解析，Type 4（ISO-DEP）走 APDU | 支持 |
| 写卡（NDEF） | Type 2：`WRITE(0xA2)` 写页 4 起；Type 4：`UPDATE BINARY` + 回写 NLEN | 支持 |
| 原始帧控制台 | 任意 hex 帧收发，用于 MIFARE Classic 等需要密钥的高级操作 | 支持 |
| 模仿（监听） | `NFC_CMD_START_POLL` 带 `TM_PROTOCOLS=NFC_DEP` → 目标模式监听 | 仅 NFC-DEP 点对点 |
| 卡模拟（UID） | 用户态直驱芯片：解绑 `nxp-nci_i2c` 后经 `/dev/i2c-3` 直说 NCI，`CORE_SET_CONFIG` 配 `LA_NFCID1(0x33)` 自定义 UID，`RF_SET_LISTEN_MODE_ROUTING` 把 ISO-DEP 路由到主机后 Listen-A 应答 T4T APDU（模拟 T4T NDEF 卡） | 支持 |
| 克隆发现过的卡片 | 发现列表一键「模拟此卡」带入 UID；读取过 NDEF 的卡片可克隆整条 NDEF 消息（`kind=message` 逐字节复制，不重组记录） | 支持 |

已知限制：

- **MIFARE Classic** 的扇区数据需要 CRYPTO1 密钥认证，本页不实现，只做免认证块读取探测；其余请使用原始帧控制台。模拟 MIFARE Classic 时仅能克隆 UID，ATQA/SAK 与协议族由 ISO-DEP 监听决定，非逐位复刻。
- 卡模拟期间内核 `nfc0` 临时下线（读写/轮询暂不可用），停止后自动重新绑定驱动并恢复上电。

### 物理屏与交互

- **唯一物理显示**：`panel/`（Slint 1.18 + Skia Vulkan，linuxkms 直驱 DRM，libinput 触摸，固定竖屏 540×1170 逻辑分辨率）。主界面横向 3 页：**系统监控 / Token 用量 / 时钟**。
- **功能抽屉**：底栏上滑打开 3 列 App 宫格，内置 **设置**、**终端**、**文件** 三个 App；统一 `PanelApp` 接口 + `REGISTRY` 注册表，新增 App 只需实现接口并注册。
- **公共自绘键盘**：终端、WiFi 密码框、文件输入页共用一套数据驱动键盘（terminal / password / input 三种变体），支持轻震、滑出取消、长按连发、长按候选、Shift 锁定、Ctrl/Alt 粘滞与 Fn 层。
- **按键**：电源键单击 = 熄屏/亮屏；双击 = 切换白光/黄光手电筒。音量上/下 = 调整默认输出 sink 音量（`wpctl`，5% 步进，长按连发，音量上解除静音）；屏幕亮着时面板左上角短暂显示窄幅台面仪表音量浮窗（36×138 竖向量表 + 等宽百分比读数，约 1.6s 淡出），熄屏时只调音量不更新 UI。监听在 `panel/src/volume.rs`（按 `capabilities/key` 位图自动发现音量键设备，跳过耳机孔伪设备），浮窗在 `panel/ui/volume-hud.slint`；macOS 预览可用 `--demo --volume-hud 62` 常显查看。

### 其他

- **Web 前端**：React 19 + HeroUI v3 + Tailwind CSS 4，暗色/亮色主题，ECharts 趋势图；顶栏含「监控 / 终端 / 文件 / NFC」四个页面。
- **Web 终端**：`/ws/terminal`，支持 resize、粘贴、断线重连、20 秒心跳；物理屏终端在面板进程内直接打开本机 PTY，不经服务端。
- **文件管理**：Web 与物理屏均提供浏览、搜索、上传/下载、编辑、重命名、复制/移动/删除、压缩/解压、目录大小扫描；Web 额外支持图片/视频预览与代码高亮。
- **实时推送**：WebSocket 推送完整 `SystemOverview` 快照，刷新间隔可在 1/3/5/10 秒间调整（默认 5 秒）。
- **历史存储**：SQLite 保存指标快照与告警，默认每 30 秒落库、保留 7 天并每小时清理。

---

## 系统架构

### 系统上下文

```mermaid
flowchart TB
    subgraph Clients["客户端"]
        direction LR
        Web["Web 浏览器<br/>监控 · 终端 · 文件 · NFC"]
        Panel["物理屏面板（独立进程）<br/>Slint + Skia Vulkan<br/>Token 页直连 XTokenHub WS"]
        APIClient["API 调用方"]
    end

    Server["device-monitor-server · Axum 0.0.0.0:3000<br/>api/* REST 处理器 · ws/* 实时推送与 Web 终端<br/>collector 采集 · alert 告警 · store SQLite · nfc 服务<br/>static/ Web 构建产物"]

    subgraph Resources["数据与外部依赖"]
        direction LR
        SQLite[("SQLite<br/>device_monitor.db<br/>metrics · alerts · settings")]
        Kernel["Linux 宿主<br/>/proc · /sys · /dev/evdev · PTY<br/>文件系统 · NFC 控制器"]
        Tools["系统命令<br/>nmcli · bluetoothctl · iw · gpsd<br/>df · dmesg · systemctl"]
        External["外部服务<br/>mihomo 控制器 :9090<br/>XTokenHub :9192"]
    end

    Web -->|"HTTP / WS"| Server
    Panel -->|"REST 127.0.0.1:3000"| Server
    APIClient -->|"REST /api/*"| Server

    Server --> SQLite
    Server --> Kernel
    Server --> Tools
    Server --> External
```

### 采集与推送流水线

```mermaid
flowchart LR
    subgraph Schedule["调度"]
        Timer["2s 分片定时器<br/>亮屏或存在 WS 客户端：refresh_secs（默认 5s）<br/>熄屏且无 WS 客户端：SCREEN_OFF_REFRESH_SECS（默认 30s）"]
        PowerKey["power_key 监听<br/>单击熄/亮屏 · 双击手电筒"]
    end

    subgraph Collect["采集（spawn_blocking）"]
        CollectFn["collect_system_overview()<br/>CPU · 内存 · 磁盘 · 温度 · 电池 · 网络<br/>进程 · mihomo · XTokenHub"]
    end

    subgraph Fanout["分发与持久化"]
        Watch[("watch 通道<br/>最新 SystemOverview")]
        Persist["落库节流<br/>METRICS_PERSIST_SECS=30s"]
        Alert["告警引擎 check()<br/>阈值判断 · 同类 300s 冷却"]
        Cleanup["每小时清理<br/>RETENTION_DAYS=7 天"]
    end

    subgraph Consume["消费端"]
        REST["GET /api/system/overview<br/>返回最新快照"]
        WS["WS /ws/realtime<br/>推送完整 JSON"]
        DB[("SQLite<br/>metrics · alerts")]
    end

    Timer -->|"到点触发"| CollectFn
    PowerKey -.->|"更新屏幕状态"| Timer
    CollectFn --> Watch
    CollectFn -->|"满足间隔"| Persist
    CollectFn -->|"每次采集"| Alert
    Watch --> REST
    Watch --> WS
    Persist --> DB
    Alert --> DB
    Cleanup -->|"过期数据 + VACUUM"| DB
```

**数据流：**

1. 后台采集循环按 `refresh_secs`（默认 5 秒，可选 1/3/5/10）调用 `collect_system_overview()`；熄屏且没有 WebSocket 客户端观察时降到 `SCREEN_OFF_REFRESH_SECS`（默认 30 秒）。采集放在 `spawn_blocking` 中执行，避免阻塞 HTTP/WebSocket。
2. 结果通过 `watch` 通道广播给 `/ws/realtime` 订阅者与 `GET /api/system/overview`；物理屏面板是独立进程，轮询本机 REST 获取最新快照（主快照每 2 秒，其余数据按 4/10/30 秒错峰刷新）。
3. 采集与落库解耦：默认每 30 秒（`METRICS_PERSIST_SECS`）把完整快照写入 SQLite；每次采集都会触发告警引擎检查；后台每小时清理过期数据并回收空间。
4. Web 前端通过 WebSocket 接收实时数据，辅助数据（硬件状态、进程、磁盘、无线、告警等）按 2–30 秒间隔 REST 轮询；物理屏 Token 用量页直连 XTokenHub（`127.0.0.1:9192`）的 API 与 WebSocket。

### 核心模块职责

| 模块 | 位置 | 职责 |
|------|------|------|
| 服务装配 | `src/lib.rs` | 初始化设置库、SQLite、告警引擎；启动后台采集/清理循环与电源键监听；注册全部路由并托管 `static/` |
| REST API | `src/api/` | 系统、CPU、网络、硬件、NFC、mihomo、文件、数据库等 `/api/*` 处理器；`archive.rs` 实现 zip / 7z / rar 压缩解压 |
| 采集与硬件控制 | `src/collector/` | 读取 `/proc`、`/sys` 并调用外部命令；采集 CPU / 内存 / 磁盘 / 温度 / 电池 / 网络 / 进程 / mihomo / XTokenHub；充电三态、背光、LED、手电筒、扬声器、GPU 控制；电源键监听 |
| WebSocket | `src/ws/` | `/ws/realtime` 广播 `SystemOverview`；`/ws/terminal` 为每个连接创建独立 PTY（每 IP 最多 5 个） |
| 告警与存储 | `src/alert/`、`src/store/` | 阈值告警（同类 300 秒冷却）与 SQLite 持久化（metrics / alerts），每小时清理过期数据 |
| NFC | `src/nfc/` | generic netlink 控制器管理、NDEF 编解码、原始帧收发、用户态卡模拟（解绑驱动后直驱 `/dev/i2c-3`） |
| 设置库 | `settings/` | `settings(key, value, updated_at)` 表、typed getter、旧文本文件迁移；`device-monitor-config` 工具 |
| 物理屏面板 | `panel/` | 独立进程：主界面 3 页（系统 / Token / 时钟）、功能抽屉 App 框架（设置 / 终端 / 文件）、公共键盘、轻震、反转过渡 splash |
| Web 前端 | `device-monitor-web/` | React 19 + HeroUI，顶栏 4 页（监控 / 终端 / 文件 / NFC），构建产物输出到 `static/` |

### 工作区与组件

仓库为 Cargo workspace，默认成员包含 root、`panel`、`settings`，`cargo build --release` 一次产出：

| 产物 | 所在 crate | 说明 |
|------|-----------|------|
| `device-monitor-server` | root（`src/`） | HTTP/WS 服务、采集、告警、存储、NFC、文件与终端 API |
| `device-monitor-panel` | `panel/` | 物理屏 GPU 面板（设备上） / macOS 预览窗口 |
| `device-monitor-panel-splash` | `panel/` | 屏幕反转切换期间的灰色过渡 splash（占住 DRM，避免黑屏闪烁） |
| `device-monitor-config` | `settings/` | 读写 settings 表的小工具，启动器用它读取有效旋转 |

补充文档：

- [ARCHITECTURE.md](ARCHITECTURE.md) — 模块分层、依赖方向、错误处理与质量门禁约定
- [AGENTS.md](AGENTS.md) — 面向编码代理的项目速查
- [panel/ui/PANEL-DESIGN.md](panel/ui/PANEL-DESIGN.md) — 物理屏设计规范与布局细节
- `.opencode/rules/` — Rust / React / 项目编码规范

---

## 技术栈

| 层级 | 技术 |
|------|------|
| 后端 | Rust 2024、Axum 0.8、Tokio、Rusqlite（bundled）、Tracing、portable-pty、zip / sevenz-rust |
| 物理屏面板 | Slint 1.18 + Skia Vulkan（wgpu，linuxkms 直驱 DRM，libinput 触摸）；macOS 使用 winit 预览 |
| 前端 | React 19、TypeScript、Vite 8、HeroUI v3、Tailwind CSS 4、Zustand、ECharts 6、xterm.js 6、CodeMirror 6；包管理器 **pnpm** |
| 部署 | systemd unit + drop-in、`device-monitor-launcher.sh`、`setup-permissions.sh` |
| CI | GitHub Actions：Rust（fmt / clippy / test）+ Web（prettier / eslint / build） |

---

## 项目结构

```text
device-monitor/
├── src/                              # Rust 服务端（device-monitor-server 库 + 二进制）
│   ├── lib.rs                        # 服务装配：设置库、采集循环、路由、静态托管
│   ├── main.rs                       # 二进制入口
│   ├── api/                          # REST 处理器（每个资源一个模块；archive.rs 为压缩实现）
│   ├── collector/                    # /proc /sys / 外部命令采集与硬件控制
│   │   ├── cpu.rs  memory.rs  disk.rs  thermal.rs  process.rs
│   │   ├── battery.rs  charge.rs     # 电池健康学习、充电三态去抖
│   │   ├── hardware.rs               # 手电筒/背光/LED/充电/GPU/扬声器
│   │   ├── network.rs                # 网卡、WiFi、蓝牙、GPS 开关与开机恢复
│   │   ├── hotspot.rs                # 热点（perseus-hotspot）状态、租约与开关
│   │   ├── mihomo.rs  xtokenhub.rs   # 代理与 AI 网关状态
│   │   └── power_key.rs              # 电源键监听（evdev）
│   ├── store/                        # SQLite 持久化（指标 / 告警）
│   ├── alert/                        # 告警引擎
│   ├── nfc/                          # NFC：netlink 控制、NDEF、原始帧、用户态卡模拟
│   └── ws/                           # WebSocket 实时推送 + PTY 终端
├── settings/                         # 共享设置 crate：settings 表 + device-monitor-config
├── panel/                            # 物理屏 GPU 面板（独立 crate）
│   ├── src/
│   │   ├── app.rs  startup.rs  runtime.rs  api.rs  config.rs
│   │   ├── poll.rs  clock.rs  format.rs  demo.rs
│   │   ├── wifi.rs  vpn.rs  keyboard.rs  haptic.rs
│   │   ├── apps/                     # 功能抽屉：mod.rs 框架 + settings / terminal / files
│   │   └── bin/splash.rs             # 反转切换过渡 splash
│   └── ui/                           # Slint 组件、页面、键盘、App 视图与设计文档
├── device-monitor-web/               # React 前端（pnpm）
│   └── src/
│       ├── components/               # 监控卡片、终端、文件管理、NFC、报表等
│       ├── hooks/                    # useWebSocket、useTerminal
│       ├── stores/                   # Zustand 状态
│       ├── api/                      # Axios 封装
│       └── types.ts  App.tsx
├── static/                           # 前端构建产物（Vite 输出，gitignore）
├── scripts/                          # systemd unit/drop-in、mihomo 脚本、CDSP 关闭脚本
├── patches/                          # 内核侧补丁（stmfts 触摸驱动）
├── .github/workflows/ci.yml          # CI 门禁
├── Cargo.toml                        # workspace 定义
├── build.sh                          # 设备上一键构建并重启服务
├── device-monitor-launcher.sh        # 启动器：API 常驻 + GPU 面板自动重拉
├── setup-permissions.sh              # 硬件 sysfs 权限修复
├── test_vibrate.rs                   # 振动马达 ioctl 测试工具（rustc 直接编译）
├── ARCHITECTURE.md  AGENTS.md
└── README.md
```

运行时生成、不纳入版本管理：`device_monitor.db*`、`static/`、`target/`、`node_modules/`、`panel.log`、`api.log`。

---

## 环境与依赖

### 后端

- **Rust 1.88+**（edition 2024，使用 let-chains）
- **Linux** 内核，具备 `/proc`、`/sys`
- 可选系统命令：`ip` / `iw` / `nmcli`（网络与 WiFi）、`bluetoothctl` / `hciconfig` / `rfkill`（蓝牙）、`pactl` / `amixer`（扬声器）、`gpspipe`（GPS）、`vibrate`（振动，源码见 `scripts/vibrate.c`，设备安装到 `/usr/local/bin/vibrate`）、`df` / `kill` / `dmesg`、`rar` / `unrar` / `7z`（RAR 压缩解压）

在 Ubuntu 上编译 `panel` 需要的系统开发包（与 CI 一致）：

```bash
sudo apt-get install -y pkg-config libfontconfig1-dev libgbm-dev libudev-dev \
  libinput-dev libdrm-dev libxkbcommon-dev
```

### 前端（开发 / 构建）

- **Node.js** 20.19+ 或 22.12+（Vite 8 要求）
- **pnpm** 9+（CI 使用 10）

### 平台说明

部分硬件路径针对**高通 Android/Linux 平台**（Mi Mix 3）定制：

- 电池：`/sys/class/power_supply/qcom-battery/`
- 充电器：`/sys/class/power_supply/pmi8998-charger/`
- USB PD：`/sys/class/typec/port*-partner/`（支持标记）与 `/sys/class/power_supply/tcpm-source-psy-*/`（revision 与当前合约）
- 无线充电：`/sys/class/power_supply/idt/`（`present` / `online`）
- 背光：`/sys/class/backlight/ae94000.dsi.0/`
- 手电筒：`/sys/class/leds/white:flash`、`yellow:flash`
- 前置闪光灯：`/sys/class/leds/front-flash/`（`brightness` 常亮 0–255、`flash_brightness`、`flash_timeout`（µs）、`flash_strobe`）
- 状态 LED：`/sys/class/leds/white:status`

移植到其它设备时需调整 `src/collector/battery.rs`、`src/collector/charge.rs`、`src/collector/hardware.rs` 中的 sysfs 路径。

**充电三态**：无线充电没有 udev 事件可监听，`qcom-battery/status` 可能一直报 `Discharging`，`pmi8998-charger/online` 只代表 USB 输入。因此 `src/collector/charge.rs` 单独启动 1 秒采样线程读取 `idt/present` + `idt/online`，连续 2 次采样一致才发布（debounce 滤掉线圈抖动），统一成 `USB 充电 / 无线充电 / 未充电` 三态（同时在线按 USB 算）。`idt` 节点不存在时静默降级为「未充电」。

**充电协议**：USB 有线优先读取 Type-C port/partner 与 TCPM source power supply，显示 `PD 版本 · 合约电压/电流`（如 `PD 3.0 · 9V/2A`）；无 PD 合约时沿用 `usb_type` 与 HVDCP 日志识别 QC 2.0/3.0、SDP、DCP、CDP。PMIC 的 `current_max` 是用户可调输入限流，不会当作 PD 合约电流。

**触摸驱动**：`stmfts` 使用 `patches/stmfts5-sense-on-and-vendor-reset.patch`（内核侧，不在本仓库构建）：`input_open` / `resume` 补发 `MS_MT_SENSE_ON (0x93)`，`configure` 轮询 `CONTROLLER_READY`，`power_on` 先拉复位再上电。

---

## 快速开始

### 1. 获取代码

```bash
git clone git@github.com:xgd16/device-monitor.git
cd device-monitor
```

### 2. 构建并运行

```bash
# 前端（产物输出到仓库根目录 static/）
cd device-monitor-web
pnpm install
pnpm build
cd ..

# 后端 + 面板 + 配置工具（输出到 target/release/）
cargo build --release

# 启动服务端（默认监听 0.0.0.0:3000）
./target/release/device-monitor-server
```

浏览器访问 `http://<设备IP>:3000`。

> 设备环境可使用 `./build.sh` 一键完成 `cargo build --release`、前端构建并 `systemctl restart device-monitor`（脚本内写死了 `/home/user/code/device-monitor`）。

### 3. 开发模式

后端监听地址固定为 `0.0.0.0:3000`，而 Vite 默认也监听 3000 并将 `/api`、`/ws` 代理到 3001，同时运行会端口冲突。二选一：

**方式 A：改后端端口为 3001（匹配现有 Vite 代理）**

```bash
# 把 src/main.rs 里的 bind = "0.0.0.0:3000" 改为 3001

# 终端 1：后端
cargo run

# 终端 2：前端热更新
cd device-monitor-web
pnpm install
pnpm dev        # http://0.0.0.0:3000，/api 与 /ws 代理到 3001
```

**方式 B：改 Vite 端口为 5173，代理仍指向 3000**

修改 `device-monitor-web/vite.config.ts` 的 `server.port` 为 `5173`，`proxy` 目标改为 `3000`，后端保持默认。

### 4. 在 macOS 上预览物理屏面板

```bash
cargo run -p device-monitor-panel -- --demo
```

使用合成数据渲染全部页面，不访问本机 API；可配合 `--page N`、`--launcher`、`--settings`、`--terminal`、`--files`、`--wifi`、`--vpn` 直达指定界面。

---

## 物理屏面板

物理屏由独立进程 `panel/` 渲染（Slint 1.18 + Skia Vulkan，直驱 KMS，固定竖屏），通过本机 REST 轮询服务端数据；macOS 使用 winit 窗口预览。

### 主界面（横向 3 页）

| 页面 | 内容 |
|------|------|
| 系统监控 | CPU 主读数与历史条、内存/磁盘、GPU/温度、进程、电池、网络、服务与告警 |
| Token 用量 | XTokenHub（`127.0.0.1:9192`）实时吞吐、模型/渠道统计、质量指标与 7 天趋势 |
| 时钟 | 大号时刻、秒刻度、天气、电池环、世界时钟、日出弧线（固定按西安 UTC+8 计算） |

底栏支持主题切换（与设置页的 `display.theme` 同源）；横向滑动切页。

### 功能抽屉与 App 框架

底栏非控件区域上滑超过 40px 打开功能抽屉（3 列 App 宫格，可滚动；手势感应区越出屏幕底边，从屏幕外底边往里滑同样有效），点击遮罩、向下滑或熄屏自动关闭。

- 统一接口：`panel/src/apps/mod.rs` 的 `PanelApp` + `REGISTRY`
- 壳层：`panel/ui/apps/launcher.slint` + `host.slint`
- 新增 App：在 `panel/src/apps/<id>/` 实现 `PanelApp` 并导出 `APP`，追加到 `REGISTRY`；Slint 视图放 `panel/ui/apps/` 并挂到 `host.slint`
- 框架统一处理：抽屉元数据、初始化、`--<id>` 演示直达、熄屏强制关闭、公共软键盘与物理键盘分发

当前注册的 App：

#### 设置（`settings`）

覆盖显示、网络、系统与电源控制：

| 分区 | 能力 |
|------|------|
| 显示与外观 | 深色/浅色主题（`display.theme`）；屏幕反转 180°（`display.flip`，通过过渡 splash + 退出重拉切换 KMS 旋转与触摸矩阵）；亮度滑块（下限 2%，拖动回调 50ms 归并后写 `POST /api/hardware/brightness`，成功后记入 `display.brightness` 并在下次启动补下发） |
| 网络与连接 | **WiFi**：全屏操作页，扫描周边网络（仅页面打开时触发扫描，SSID/加密/频段/信号），公共键盘输入密码连接，查看 BSSID/IP，支持断开与忘记网络；**代理节点**：`VpnOverlay` 切换模式、选节点、测延迟、更新订阅；**蓝牙**：开关、扫描（约 8 秒带 RSSI）、配对/连接/断开/忘记；**GPS**：开关、服务状态与经纬度/海拔/精度/速度，子页可见且亮屏时每 2 秒刷新；**热点**：开关 `perseus-hotspot.service`，显示 SSID / 密码 / 信道 / 地址、客户端租约与不可用原因，开启前预检上游 WiFi 已连接且位于信道 149，关闭同时 `disable` 开机自启 |
| 系统 | 系统版本/名称、内核、架构、设备型号、主机名、IPv4、面板版本、运行时长、负载与资源摘要；采集间隔 1/3/5/10 秒（`POST /api/system/refresh`，立即生效并持久化） |
| 电源 | 重启 / 关机（二次确认后 `POST /api/system/power`，服务端延迟 1.5 秒执行 `systemctl --no-block`，面板先显示提示；失败保留确认层可重试） |

GPS / 蓝牙开关状态写入 settings 表（`network.gps_enabled` / `network.bluetooth_enabled`），开机后由服务恢复一次：使用 `/run/device-monitor/wireless-restored` 标记去重，普通 `systemctl restart` 不会覆盖用户后来修改的状态；状态缺失时先把当前实际状态固化为基线。

#### 终端（`terminal`）

- 面板进程内使用 `portable-pty` 直接打开本机 PTY（root login shell，默认 `/bin/bash -l`，`HOME=/root`），不经过服务端 `/ws/terminal`。
- 自研 VT 解析器：光标、擦除、滚动区、SGR 16/256/真彩色、主备屏、DECCKM、DEC Special Graphics、OSC 跳过、DSR 响应。
- `TermSpan` 合段渲染 + 常亮块光标；主屏 1000 行回滚，触摸滚屏与回到底部。
- 列数按实测字宽自适应（左对齐 8px 内边距）；键盘展开 45 行 / 收起 72 行并发送 `TIOCSWINSZ`。
- 终端打开期间暂停后台 UI 更新；返回或熄屏结束整个 shell 进程组。

#### 文件（`files`）

- 浏览：目录加载/排序/过滤/选择/剪贴板/长按菜单/路径导航/排序面板
- 操作：新建、重命名、前往路径、递归复制/移动、粘贴、删除、压缩、解压、目录大小扫描
- 搜索：当前目录即时过滤 + 面板侧递归搜索（限深度与条数，可取消）
- 预览与编辑：文本着色窗口与查找、图片缩放/切换、十六进制视图、信息卡、原生多行编辑（保存冲突保护）
- 输入页与 WiFi 密码框共用公共键盘的 `input` / `password` 变体

### 公共自绘键盘

实现位于 `panel/ui/keyboard.slint`（渲染）+ `panel/src/keyboard.rs`（控制器），数据驱动 `KeyCap` 模型，布局分 `terminal` / `password` / `input` 三套变体：

- **按压行为**：按下立即高亮并轻震（`panel/src/haptic.rs` 直驱 haptics 输入设备 `spmi_haptics` / `pmi8998_haptics`，`FF_RUMBLE` 12ms / 20%，不 `spawn` 外部 `vibrate`）；抬手提交，手指滑出按键取消；整块键盘一个指针层统一命中，多指只跟踪第一触点。
- **长按**：退格 / Delete / 方向键 350ms 后每 55ms 连发并保留修饰键；字母/标点/数字键长按弹出候选层（如 q–p 对应 1–0），拖选高亮、松手提交、滑出取消；Shift 单点一次大写、长按切换大写锁。
- **修饰键**：Ctrl / Alt 粘滞可叠加、再点取消、使用后自动复位；完整 xterm 编码（Ctrl/Alt+方向键、Home/End/PgUp/PgDn/Delete、Shift+Tab=`ESC [ Z`、Ctrl+Space=NUL、Alt+Backspace=`ESC DEL`、Alt+字符=ESC 前缀、F1–F12 等）。
- **终端布局**：顶排 `Esc / Ctrl / Alt / Tab / ← / ↑ / ↓ / → / Home / End`；底排 `PgUp / PgDn / Del / Fn / | / ~ / \` / _ / 收起`；含字母、123 符号、扩展符号与 Fn 层。
- **WiFi 密码**：主题化数字/符号布局，保留 `清空`，底部「取消 / 连接」动作按钮不震屏。

### 熄屏、背光与电源语义

- **熄屏**：电源键 / `POST /api/hardware/screen` 只写背光 `bl_power`（4 = 灭）。熄屏时服务端对 `stmfts` 的 evdev 节点做 `EVIOCGRAB` 独占：事件只进服务端 fd 并被丢弃，libinput 收不到，黑屏下的触摸不会误触面板；亮屏释放 grab 即恢复。不走 input `inhibited`（避免驱动反复切换 FTS5 scan mode 导致触摸 IC 失效）。服务端每 2 秒巡检 `bl_power`，外部直接改背光也会同步。
- **触摸矩阵**：Slint linuxkms 只旋转渲染、不旋转输入，启动器通过 udev 规则 `70-stmfts-rotation.rules` 维护 `LIBINPUT_CALIBRATION_MATRIX`：0° 为 `1 0 0 0 1 0`，180° 为 `-1 0 1 0 -1 1`。
- **背光兜底**：面板退出时 DRM 关闭 CRTC，msm 驱动会把 `bl_power` 置 4，而新面板实例只渲染不 unblank。启动器每次拉起面板前先写 `bl_power=0`，避免「进程在跑、画面在画、屏幕全黑」。
- **熄屏降负载**：服务端采集在熄屏且无 WS 客户端时降到 `SCREEN_OFF_REFRESH_SECS`（默认 30 秒）；面板系统轮询跳过上屏。亮屏后 ≤2 秒恢复满频。
- **自动 suspend**：默认关闭；`device-monitor-config set power.suspend_on_screen_off 1` 启用。熄屏后延迟 3 秒确认屏幕仍灭且 `device-monitor-panel` 存在，执行 `systemctl suspend -i`（需要 polkit 规则，示例见 `scripts/10-systemd-logind-root-ignore-inhibitors.rules`）；失败只记录不重试，面板进程缺失时跳过。
- **电源键**：`collector/power_key.rs` 监听 evdev；单击切换屏幕、双击切换白光/黄光手电筒。

### 启动器

`device-monitor-launcher.sh` 由 `device-monitor.service` 调用：

1. 解绑内核 framebuffer 控制台（fbcon），避免控制台重画盖住面板；
2. 启动 API 服务（最多等 1.5 秒健康检查，面板首帧不依赖 API）；
3. 读取 `device-monitor-config effective-rotation`，同步触摸矩阵，兜底点亮背光，启动 GPU 面板；
4. 面板退出后自动重拉：计划内退出（rc=0，如屏幕反转）1 秒后拉起，异常退出等待 5 秒。

| 启动器 / 面板变量 | 说明 | 默认 |
|--------------------|------|------|
| `SLINT_SCALE_FACTOR` | 面板缩放（2 → 逻辑 540×1170） | `2` |
| `SLINT_KMS_ROTATION` | KMS 旋转，由启动器/设置库决定（0 / 180） | 由 `display.flip` 推导 |
| `LANG` / `LC_ALL` | 启动器固定为 `zh_CN.UTF-8` | — |
| `PANEL_FONT_BODY` / `PANEL_FONT_MONO` / `PANEL_TEXT_NUDGE` | 预览/校准用字体与垂直居中补偿覆盖 | macOS 预览默认苹方/Menlo |

> 服务进程与面板不接收业务命令行参数；面板仅支持预览参数（`--demo`、`--page <0-2>`、`--launcher`、`--settings`、`--terminal`、`--files`、`--wifi`、`--vpn`）。

---

## 部署与运维

### systemd 服务

仓库提供 `scripts/systemd/device-monitor.service` 及三个 drop-in：

| drop-in | 作用 |
|---------|------|
| `launcher.conf` | 改用 `device-monitor-launcher.sh`，输出写入 journal（写 tty1 会触发 fbcon 重画覆盖面板） |
| `wait-for-network.conf` | 移除 `After`/`Wants` 中的 `network-online.target` / `network.target`，服务在 `basic.target` 即可启动，WiFi 未连上也不阻塞首屏 |
| `priority.conf` | 开机排在其它设备服务之前（`Before=`），并设 `Nice=-10 / CPUWeight=10000 / IOWeight=10000 / OOMScoreAdjust=-500` |

常用命令：

```bash
./build.sh                                  # 构建并重启（设备环境）
sudo systemctl restart device-monitor
journalctl -u device-monitor -f              # 启动器日志（服务端见 api.log，面板见 panel.log）
```

> 服务输出由启动器重定向到工作目录下的 `api.log`（追加写）；面板输出写入 `panel.log`（每次启动清空）；`journalctl` 主要看到启动器日志。

### 硬件权限

以 root 执行：

```bash
sudo ./setup-permissions.sh
```

脚本对以下节点执行 `chmod 666`（缺失时跳过）：

- 手电筒 LED：`white:flash/brightness`、`yellow:flash/brightness`
- 前置闪光灯：`front-flash/brightness`、`flash_brightness`、`flash_timeout`、`flash_strobe`
- 状态 LED：`white:status/brightness`
- 背光：`ae94000.dsi.0/brightness`、`bl_power`
- 充电：`pmi8998-charger/current_max`、`status`
- GPU：`devfreq/5000000.gpu/max_freq`、`min_freq`

释放内存（`clear-memory`）另外需要 root 权限写 `/proc/sys/vm/drop_caches`。

振动依赖系统 `vibrate` 命令，或直接使用 ioctl 测试工具：

```bash
rustc test_vibrate.rs -o test_vibrate
sudo ./test_vibrate 500   # 振动 500ms
```

### 省电与其他脚本

- `scripts/disable-cdsp.service` / `disable-cdsp.sh`：开机在 `multi-user.target` 后把未使用的 `cdsp` remoteproc 置为 `offline`（modem 不能停，停掉后 ath10k 会 `-108` 且 WiFi 数据面失效；ADSP 负责音频；SLPI 被 `hexagonrpcd-sdsp` 使用）。需要时手动 `echo start > /sys/class/remoteproc/remoteproc1/state` 恢复。
- `scripts/fetch_sub.py`、`scripts/setup-mihomo-subscription.sh`、`scripts/mihomo-local-overrides.yaml`：mihomo 订阅更新与本地覆盖配置示例。
- `scripts/10-systemd-logind-root-ignore-inhibitors.rules`：熄屏自动 suspend 所需的 polkit 规则示例。

---

## API 参考

所有 REST 接口前缀为 `/api`，统一响应信封：

```json
// 成功
{ "code": 0, "data": { } }

// 失败
{ "code": -1, "error": "错误信息" }
```

### 系统与通用指标

| 方法 | 路径 | 说明 |
|------|------|------|
| GET | `/api/system/overview` | 完整系统概览（后台采集的最新快照） |
| GET | `/api/system/info` | 静态系统信息：`os_pretty` / `os_name` / `os_version` / `kernel` / `arch` / `model` / `hostname` |
| GET | `/api/system/refresh` | 当前刷新间隔与可选档位 |
| POST | `/api/system/refresh` | 设置刷新间隔，body `{ "secs": 1 \| 3 \| 5 \| 10 }`，立即生效并持久化到 `ui.refresh_secs` |
| POST | `/api/system/power` | 重启/关机，body `{ "action": "reboot" \| "poweroff" }`，1.5 秒后执行 `systemctl --no-block`，同一时间只接受一个请求 |
| GET | `/api/cpu` | CPU 使用率与频率（返回采集快照，避免插入采样污染差分） |
| GET | `/api/cpu/governor` | 当前 governor 与可用策略 |
| POST | `/api/cpu/governor` | 设置 governor，body `{ "governor": "schedutil" }` |
| GET | `/api/cpu/frequency` | CPU 频率信息 |
| POST | `/api/cpu/low-power` | 低频省电模式，body `{ "max_freq": 1000000 }`（kHz，可选；不传则取最低可用频率） |
| POST | `/api/cpu/normal` | 恢复正常模式 |
| GET | `/api/memory` | 内存与 Swap |
| GET | `/api/disk` | 磁盘分区与 I/O |
| GET | `/api/thermal` | 温度传感器列表 |
| GET | `/api/battery` | 电池状态（含 `charge_source` / `charge_label` 三态、`effective_max_pct` / `display_capacity_pct` / `is_degraded` / `at_charge_limit`） |
| GET | `/api/history/metrics` | 历史指标序列：`range=1h\|6h\|24h\|7d`（默认 1h）、`max_points`（默认 500，限制 50–2000）；返回时间戳与 CPU、内存、负载、电量、功率、最高温、进程数、网络速率等序列 |

### 网络（WiFi / 蓝牙 / GPS / 热点）

| 方法 | 路径 | 说明 |
|------|------|------|
| GET | `/api/network` | 网络接口列表 |
| GET | `/api/network/wifi` | 当前 WiFi 连接信息 |
| GET | `/api/network/wifi/scan` | 扫描周边 WiFi（`nmcli dev wifi list --rescan yes`，约 3 秒，仅按需调用）。返回 `ssid` / `bssid` / `signal`（0–100）/ `security` / `secure` / `frequency_mhz` / `channel` / `band` / `in_use` / `saved`，同 SSID 去重取最强信号并降序 |
| POST | `/api/network/wifi/connect` | 连接 WiFi，body `{ "ssid", "password" }`；密码留空先尝试已保存配置，开放网络可省略密码；最长等 DHCP 45 秒 |
| POST | `/api/network/wifi/disconnect` | 断开 `wlan0` 当前连接 |
| POST | `/api/network/wifi/forget` | 忘记网络（删除该 SSID 的全部 NM 配置），body `{ "ssid" }` |
| GET | `/api/network/bluetooth` | 适配器信息（powered/discovering/address/name）与已知设备列表（paired/connected/trusted/rssi） |
| POST | `/api/network/bluetooth` | 开关蓝牙，body `{ "enabled": true }`；优先 `bluetoothctl power on/off`，BlueZ 未接管时退回 `hciconfig` + `rfkill`；状态写入 `network.bluetooth_enabled` |
| GET | `/api/network/bluetooth/scan` | 扫描附近蓝牙设备约 8 秒，返回适配器信息与设备列表（含 RSSI） |
| POST | `/api/network/bluetooth/pair` | 配对并 trust，body `{ "address": "AA:BB:..." }`（`--agent NoInputNoOutput`，Just Works） |
| POST | `/api/network/bluetooth/connect` | 连接已配对设备，body `{ "address" }` |
| POST | `/api/network/bluetooth/disconnect` | 断开设备，body `{ "address" }` |
| POST | `/api/network/bluetooth/remove` | 忘记（移除）设备，body `{ "address" }` |
| GET | `/api/network/gps` | GPS 状态：`enabled`（`perseus-gps.service`）、`gpsd`、`mode`（0 未知 / 1 无定位 / 2 2D / 3 3D）与 `lat` / `lon` / `alt` / `epx` / `epy` / `speed` |
| POST | `/api/network/gps` | 开关 GPS，body `{ "enabled": true }`；调用 `perseus-gps on/off`（lhd → glgps → gpsd），关闭同时 `disable` 服务；状态写入 `network.gps_enabled` |
| GET | `/api/network/hotspot` | 热点状态：`enabled`（开机自启）、`active`（服务 active 且 `ap0` 存在）、`state`、`ssid` / `password` / `channel`（运行时读取设备 `/etc/perseus-hotspot/hostapd.conf`，密码不入库）、`ip`、`clients`（dnsmasq 租约 `ip` / `mac` / `hostname`，未广播时为空）与 `hint`（不可用原因） |
| POST | `/api/network/hotspot` | 开关热点，body `{ "enabled": true }`；开启前预检上游 `wlan0` 已连接且信道 149，再 `systemctl enable` + `start perseus-hotspot`；关闭执行 `systemctl disable --now perseus-hotspot` |

### 进程、日志与告警

| 方法 | 路径 | 说明 |
|------|------|------|
| GET | `/api/process` | 进程列表（按内存降序） |
| GET | `/api/process/{pid}` | 进程详情 |
| POST | `/api/process/{pid}/kill` | 发送信号，body `{ "signal": "TERM" }`；支持 `TERM` / `KILL` / `STOP` / `CONT` / `HUP` / `USR1` / `USR2` |
| GET | `/api/logs` | 查询参数 `lines`、`keyword`、`level`；来源优先级 `/var/log/messages` → `/var/log/syslog` → `dmesg` |
| GET | `/api/alerts` | 最近 50 条告警 |
| GET | `/api/alerts/config` | 告警阈值配置（默认值） |
| PUT | `/api/alerts/config` | 校验并回显阈值；**当前不会同步到运行中的告警引擎**（TODO） |

告警阈值默认值：

| 字段 | 默认值 | 说明 |
|------|--------|------|
| `cpu_temp_threshold` | 70.0 | 最高温度阈值（°C） |
| `memory_threshold` | 90.0 | 内存使用率（%） |
| `disk_threshold` | 90.0 | 磁盘使用率（%，当前未参与判定） |
| `battery_low_threshold` | 15 | 低电量（%，非充电状态，边沿触发） |
| `battery_temp_threshold` | 45.0 | 电池温度（°C） |

另有 XTokenHub 服务离线告警。同类告警冷却时间 300 秒。

### 硬件控制

| 方法 | 路径 | 请求体 | 说明 |
|------|------|--------|------|
| GET | `/api/hardware` | — | 当前硬件状态（手电筒、前置闪光灯、状态 LED、CPU 联动、亮度、屏幕、充电三态与 PD/QC 协议合约、GPU、WiFi 省电、扬声器） |
| POST | `/api/hardware/flashlight` | `{ "led": "white", "on": true }` | 手电筒 |
| POST | `/api/hardware/front-flash/torch` | `{ "on": true }` 或 `{ "brightness": 128 }`（0 关闭，最大 255） | 前置闪光灯常亮 |
| POST | `/api/hardware/front-flash/strobe` | `{ "brightness": 375000, "timeout_ms": 500 }` | 前置闪光灯闪一下 |
| POST | `/api/hardware/brightness` | `{ "percent": 80 }` | 屏幕亮度 0–100 |
| POST | `/api/hardware/screen` | `{ "on": true }` | 屏幕背光开关 |
| POST | `/api/hardware/screen/toggle` | — | 切换屏幕背光 |
| POST | `/api/hardware/vibrate` | `{ "duration_ms": 500 }` | 振动一次 |
| POST | `/api/hardware/vibrate/pattern` | `{ "segments": [{ "duration_ms": 200, "strong_pct": 100, "weak_pct": 0 }], "repeat": false }` | 多段振动模式 |
| POST | `/api/hardware/vibrate/stop` | — | 停止振动 |
| POST | `/api/hardware/status-led` | `{ "on": true, "percent": 50 }`（均可选） | 状态 LED |
| POST | `/api/hardware/cpu-status-led-link` | `{ "enabled": true }` | CPU 使用率联动状态 LED 亮度 |
| POST | `/api/hardware/charge-current` | `{ "microamps": 1000000 }` | 充电电流上限（µA）；按来源限幅：USB ≤ 3.6A、无线 ≤ 2A，超限报错 |
| POST | `/api/hardware/charge-mode` | `{ "power_only": true }` | 仅供电不充电 / 正常充电 |
| POST | `/api/hardware/gpu-max-freq` | `{ "max_mhz": 596 }` | GPU 频率上限（可选值见 `available_freqs_mhz`） |
| POST | `/api/hardware/wifi-power-save` | `{ "enabled": true }` | WiFi 省电模式 |
| POST | `/api/hardware/speaker/volume` | `{ "percent": 60 }` | 外放音量 0–100 |
| POST | `/api/hardware/speaker/mute` | `{ "muted": true }` | 静音 / 取消静音 |
| POST | `/api/hardware/speaker/test` | — | 播放测试音 |
| POST | `/api/hardware/clear-memory` | — | 释放页缓存（需 root） |

### NFC

| 方法 | 路径 | 请求体 / 参数 | 说明 |
|------|------|---------------|------|
| GET | `/api/nfc/status` | — | 控制器状态、轮询/监听状态、安全单元、能力矩阵（含不可用原因） |
| GET | `/api/nfc/tags` | — | 已发现卡片列表（UID 冒号分隔、协议、ATQA/SAK/ATS、技术类型、是否已离开） |
| GET | `/api/nfc/events` | `?limit=50` | 最近事件（发现/离开/监听激活/原始帧/错误） |
| POST | `/api/nfc/power` | `{ "up": true }` | 控制器上电 / 下电 |
| POST | `/api/nfc/poll` | `{ "action": "start", "protocols": ["iso14443a","mifare","nfc_dep"] }` | 开始/停止轮询（`protocols` 省略 = 全选） |
| POST | `/api/nfc/listen` | `{ "action": "start" }` | 开启/关闭 NFC-DEP 监听（点对点目标模式，非卡模拟） |
| POST | `/api/nfc/read` | `{ "target_index": 1, "protocol": "mifare", "mode": "ndef" }` | 读取 NDEF；`mode: "pages"` 时按 `start_page` / `page_count` 转储原始页 |
| POST | `/api/nfc/write` | `{ "target_index": 1, "kind": "text", "value": "你好", "lang": "zh" }` | 写入 NDEF（`kind`: `text` / `uri` / `raw`） |
| POST | `/api/nfc/raw` | `{ "target_index": 1, "protocol": "mifare", "tx_hex": "3000", "timeout_ms": 800 }` | 原始帧收发（返回 tx/rx/耗时/错误） |
| GET | `/api/nfc/emulate` | — | 卡模拟状态与事件（running / active / uid / ndef_hex / 最近事件） |
| POST | `/api/nfc/emulate` | `{ "action": "start", "uid": "db4c1b5a", "kind": "text", "value": "你好", "lang": "zh" }` | 开始/停止 UID 卡模拟（`kind`: `text` / `uri` / `raw` / `message`，`message` = `raw_hex` 整条 NDEF 消息逐字节克隆）；模拟期间其它 NFC 接口返回互斥错误 |

协议名：`jewel` / `mifare` / `felica` / `iso14443a` / `nfc_dep` / `iso14443b` / `iso15693`。

### 代理（mihomo）

| 方法 | 路径 | 说明 |
|------|------|------|
| GET | `/api/mihomo/options` | 节点弹窗数据：当前模式、顶层策略组、当前选择与组内全部成员（策略组附带最终叶子） |
| POST | `/api/mihomo/mode` | 切换运行模式，body `{ "mode": "rule" \| "global" \| "direct" }`（mihomo `PATCH /configs`） |
| POST | `/api/mihomo/delay` | 触发当前顶层策略组测速（mihomo `GET /group/{group}/delay`，3s/节点），返回带最新延迟与排序依据的 options |
| POST | `/api/mihomo/select` | 策略组内选节点，body `{ "group": "Proxy", "name": "..." }`；校验成员后调用 mihomo `PUT /proxies/{group}` |
| POST | `/api/mihomo/subscription/update` | 执行订阅更新脚本（`MIHOMO_FETCH_SUB_SCRIPT`），返回脚本输出与上次更新时间 |

### 数据库

| 方法 | 路径 | 说明 |
|------|------|------|
| GET | `/api/database/stats` | 记录数与时间范围 |
| POST | `/api/database/cleanup` | 清理超过保留期（默认 7 天）的数据并回收空间（VACUUM + WAL checkpoint） |

### 文件管理

| 方法 | 路径 | 说明 |
|------|------|------|
| GET | `/api/files/list?path=` | 列目录（默认 `/`） |
| GET | `/api/files/stat?path=` | 文件/目录元信息 |
| GET | `/api/files/read?path=&offset=&limit=` | 读取文件（默认 256KB，最大 1MB）；返回 `total_size` / `read_size` / `truncated`；含 NUL 返回 `is_binary`，少量非法 UTF-8 返回 `encoding=utf-8-lossy`（只读） |
| PUT | `/api/files/write` | 写文本文件，body `{ "path", "content", "create"?, "expected_size"? }`；`expected_size` 与磁盘不一致时拒绝覆盖；临时文件 + rename 原子写 |
| POST | `/api/files/upload` | multipart 上传，`path` + `file` 字段；流式落盘，单请求上限 4GB |
| GET | `/api/files/download?path=&inline=` | 文件流；`inline=true/1` 内嵌预览（正确 MIME / RFC 5987 中文名）；支持单段 `Range`（206） |
| GET | `/api/files/thumb?path=&size=` | 图片缩略图（JPEG，磁盘缓存，默认 240、最大 1024；视频/HEIC 返回 415） |
| POST | `/api/files/mkdir` | 创建目录，body `{ "path" }` |
| POST | `/api/files/rename` | 重命名，body `{ "from", "to" }` |
| POST | `/api/files/move` | 移动，body `{ "from", "to" }` |
| POST | `/api/files/copy` | 复制文件，body `{ "from", "to" }` |
| DELETE | `/api/files/delete?path=&recursive=` | 删除文件或目录 |
| POST | `/api/files/compress` | 压缩，body `{ "paths": [...], "output": "/path/a.zip", "format": "zip\|7z\|rar" }` |
| POST | `/api/files/extract` | 解压，body `{ "path": "/path/a.zip", "dest": "/path/out", "overwrite"? }` |
| POST | `/api/files/dirsize/scan` | 启动目录大小扫描，body `{ "root": "/当前目录", "paths": ["/dir/a", "/dir/b"] }`；已有任务运行时返回同一 `job` 且 `adopted: true` |
| GET | `/api/files/dirsize/status?job=` | 进度与结果：`state`（running/done/cancelled/error）、`scanned`/`total`、实时 `bytes`/`files`、`sizes` 映射 |
| POST | `/api/files/dirsize/cancel` | 取消扫描，body `{ "job"?: "..." }` |

压缩格式支持：

| 格式 | 压缩 | 解压 |
|------|------|------|
| zip | 纯 Rust 内置 | 纯 Rust 内置 |
| 7z | 纯 Rust（sevenz-rust） | 纯 Rust 内置 |
| rar | 需系统 `rar` 命令 | 需系统 `unrar` 或 `7z` 命令 |

路径经 `canonicalize` 规范化并防护 `../` 穿越与解压 Zip Slip；可访问完整文件系统。目录大小扫描在后台任务中递归统计，跳过 symlink 与 `/proc`、`/sys`、`/dev`，权限错误计数后继续；单次「全扫」最多 5000 个顶层目录；离开文件页会自动取消未完成任务。

---

## WebSocket 协议

### 实时指标 `/ws/realtime`

- 连接后每次后台采集完成（默认 5 秒，随 `refresh_secs` 调整；熄屏且无客户端时 30 秒）推送一条 `SystemOverview` JSON 文本消息。
- 前端断线后每 3 秒自动重连。

示例结构：

```json
{
  "cpu": { "overall_usage": 12.5, "cores": [], "busy_cores": 0.6, "online_cores": 4 },
  "memory": { "total_mb": 5542, "used_mb": 858, "usage_percent": 15.5 },
  "thermal": [],
  "battery": { "capacity": 85, "status": "Discharging", "power_w": 2.7, "effective_max_pct": 99, "is_degraded": false },
  "network": [],
  "mihomo": { "available": true, "mode": "rule", "root_group": "Proxy", "active_group": "自动选择",
               "selection": "auto", "selection_label": "自动选择", "active_proxy": "...", "connection_count": 12 },
  "xtokenhub": { "available": true, "status": "active", "error": "" },
  "uptime": 86400.0,
  "load_avg": [0.5, 0.3, 0.2],
  "process_count": 256,
  "timestamp": 1718366400
}
```

### Web 终端 `/ws/terminal`

每个连接独立 PTY shell 会话（默认 `$SHELL` 或 `/bin/sh`）。每个客户端 IP 最多 5 个并发会话（超出返回 429）；180 秒收不到任何客户端消息则断开并回收 PTY。

| 方向 | 类型 | 说明 |
|------|------|------|
| 客户端 → 服务端 | Binary | 键盘/粘贴输入（原始字节） |
| 客户端 → 服务端 | Text JSON | `{"type":"resize","cols":80,"rows":24}`；`{"type":"ping"}`（前端每 20 秒一次） |
| 服务端 → 客户端 | Binary | PTY 输出 |
| 服务端 → 客户端 | Text JSON | `{"type":"pong"}`；`{"type":"exit","code":0}` |

---

## 数据存储

SQLite 数据库文件默认在工作目录下 `device_monitor.db`（WAL 模式，可用 `DEVICE_MONITOR_DB` 覆盖）：

| 表 | 内容 |
|----|------|
| `metrics` | 每次落库的完整 `SystemOverview` JSON 快照（实测约 3.3 KB/行） |
| `alerts` | 告警记录（level、title、message） |
| `settings` | `key` / `value` / `updated_at`，统一存运行时设置与少量持久状态（服务端、面板、启动器共用） |

### settings 键

| 键 | 说明 | 默认 |
|----|------|------|
| `ui.refresh_secs` | 采集与推送间隔（秒，仅允许 1/3/5/10） | `5` |
| `display.flip` | 竖屏反转 180° | `0` |
| `display.theme` | 面板主题（`dark` / `light`） | `dark` |
| `display.brightness` | 上次成功下发的亮度（2–100） | 无（启动时补下发） |
| `power.suspend_on_screen_off` | 熄屏后自动 suspend | `0` |
| `network.gps_enabled` | GPS 开关记忆 | 无 |
| `network.bluetooth_enabled` | 蓝牙开关记忆 | 无 |
| `battery.*` | 电池容量学习与会话状态（`effective_max_pct` / `session_peak_pct` / `low_streak` / `session_done` / `capacity_mah` / `discharge`） | — |

旧版零散文本文件（`refresh_secs.txt`、`panel-*.txt`、`battery_*.txt`）会在服务端或面板首次启动时自动导入 settings 表并删除；`rotation.txt` / `panel-orientation.txt` 等已废弃文件直接清理。升级时请一并更新 server / panel / device-monitor-config 三个二进制，避免新旧版本混用。

查看/修改：

```bash
target/release/device-monitor-config list
target/release/device-monitor-config get display.flip
target/release/device-monitor-config set power.suspend_on_screen_off 1
target/release/device-monitor-config effective-rotation
```

### 保留与清理

- 指标落库默认每 30 秒（`METRICS_PERSIST_SECS` 可调），约 2900 行/天，7 天约 60 MB；若改回 5 秒则约 1.7 万行/天、7 天约 370 MB。
- 后台任务每小时删除超过 `RETENTION_DAYS`（默认 7 天）的 metrics 与 alerts，随后 `VACUUM` 并 `PRAGMA wal_checkpoint(TRUNCATE)`。
- WAL 模式下 `VACUUM` 会先整库重写进 WAL 再 checkpoint，清理后短时间内 WAL 可达库大小量级；需要立刻回收空间时可调用 `POST /api/database/cleanup`。

---

## 配置参考

### 环境变量

| 变量 | 作用域 | 说明 | 默认值 |
|------|--------|------|--------|
| `RUST_LOG` | 服务端 / 面板 | 日志级别（`tracing_subscriber` env-filter） | `info` |
| `DEVICE_MONITOR_DB` | 服务端 / 面板 / config | 数据库路径（指标、告警、设置共用；相对路径按进程工作目录解析） | `device_monitor.db` |
| `RETENTION_DAYS` | 服务端 | 历史数据保留天数 | `7` |
| `METRICS_PERSIST_SECS` | 服务端 | 指标落库间隔（秒），不影响实时采集 | `30` |
| `SCREEN_OFF_REFRESH_SECS` | 服务端 | 熄屏且无 WS 客户端时的采集间隔（秒，最小 5） | `30` |
| `MIHOMO_CONTROLLER` | 服务端 | mihomo 外部控制器地址 | `http://192.168.1.110:9090` |
| `MIHOMO_FETCH_SUB_SCRIPT` | 服务端 | 订阅更新脚本路径 | `/home/user/code/fetch_sub.py` |
| `BATTERY_EFFECTIVE_MAX_PCT` | 服务端 | 强制指定电池实际容量上限 SOC（跳过学习） | 未设置 |
| `SHELL` | 服务端 / 面板终端 | Web 终端默认 shell；面板终端优先 `$SHELL`，回退 `/bin/bash -l` | `/bin/sh` |
| `LANG` / `LC_ALL` | 服务端 / 面板 | 字符集；启动器固定为 `zh_CN.UTF-8` | 系统默认 |
| `SLINT_SCALE_FACTOR` | 面板 | 物理屏缩放（2 → 逻辑 540×1170） | `2` |
| `PANEL_FONT_BODY` / `PANEL_FONT_MONO` / `PANEL_TEXT_NUDGE` | 面板 | 预览/校准覆盖字体与垂直居中补偿 | 平台默认 |

示例：

```bash
RUST_LOG=debug ./target/release/device-monitor-server
```

### 命令行参数

- `device-monitor-server`：无命令行参数。
- `device-monitor-config`：`list` / `get KEY` / `set KEY VALUE` / `effective-rotation`。
- `device-monitor-panel`：`--demo`（macOS 合成数据预览）、`--page <0-2>`（直达第 1–3 页）、`--launcher` / `--settings` / `--terminal` / `--files` / `--wifi` / `--vpn`（演示直达，真机无效）。

---

## 开发与质量门禁

本地与 CI 均需通过：

```bash
# Rust（workspace）
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# 前端
cd device-monitor-web
npx prettier --check src/
pnpm lint
pnpm build
```

开发约定（详见 `ARCHITECTURE.md` 与 `.opencode/rules/`）：

- 服务端入口逻辑收敛在 `lib.rs::run`；`api` / `ws` 依赖 `collector`、`store`、`alert`、`settings`；`collector` 只依赖 `settings` 与系统接口。
- 面板功能模块通过 `api.rs` 访问本机 HTTP、通过 `runtime.rs` 与 UI 事件循环交互、通过 `config.rs` 读取常量；线程使用 `runtime::spawn_named`。
- 新增服务端 API 在 `src/api/` 扩展模块并在 `lib.rs::run` 注册路由，保持统一响应信封。
- 新增面板 App 只需实现 `PanelApp` 并注册到 `REGISTRY`，Slint 视图挂到 `panel/ui/apps/host.slint`。
- 生产代码禁止 `unwrap()` / `expect()` / `panic!()`；日志统一使用 `tracing`。
- 前端页面状态与网络差分放在 Zustand store，组件只做展示与事件，API 调用集中在 `src/api/`。

---

## 常见问题

### 前端页面空白

确认已执行 `pnpm build` 且仓库根目录 `static/index.html` 存在（Vite `outDir` 指向 `../static`）。后端通过 `ServeDir` 托管 `static/`。

### 物理屏黑屏 / 画面被控制台日志盖住

- 面板直驱 KMS 要求内核 framebuffer 控制台（fbcon）处于解绑状态，`device-monitor-launcher.sh` 会自动处理；面板日志见 `panel.log`。
- 若进程在跑但屏幕全黑，通常是面板退出时 `bl_power` 被置 4；启动器每次拉起面板前会写回 `bl_power=0`，手动启动面板时也需注意。

### 硬件控制返回权限错误

以 root 运行 `setup-permissions.sh`，并确认 sysfs 路径与设备匹配。

### WiFi 信息为空

确认存在 `wlan0` 接口且已安装 `iw` / `nmcli`；不同设备网卡名可能不同，需要修改 `src/collector/network.rs`。

### 开发模式 API 请求失败

检查 Vite 代理端口与后端监听端口是否一致（见「开发模式」）。

### 面板终端与 Web 终端有什么区别？

物理屏终端在面板进程内直接开本机 PTY，不依赖 HTTP 服务；Web 终端通过 `/ws/terminal` 由服务端创建 PTY。两者各自受进程权限与 shell 环境影响。

### 数据库越来越大

`metrics` 表逐条存整份概览 JSON，体积 ≈ 行大小（约 3.3 KB）× 落库频率 × 保留天数：

```bash
# 记录数与时间跨度：oldest_metric/newest_metric 差值应 ≤ 保留天数
curl -s http://127.0.0.1:3000/api/database/stats
# 清理任务是否在跑（每小时一行）
grep -a 数据清理 api.log || journalctl -u device-monitor | grep 数据清理
```

跨度正常说明清理在跑，体积问题来自落库频率：调大 `METRICS_PERSIST_SECS`（如 60），或调用 `POST /api/database/cleanup` 立刻回收。启动日志会打印生效配置，例如 `历史数据：每 30 秒落库，保留 7 天`。

---

## 安全说明与许可证

- 本项目源码仅供学习与个人使用。
- 进程终止、内存清理、硬件控制、**Web 终端**、**文件管理**、NFC、电源操作等接口**没有鉴权**，且服务默认监听 `0.0.0.0:3000`，等同 shell 级访问权限。部署到生产环境前请自行评估并做好网络隔离与访问控制。

---

## 相关链接

- [Axum Web 框架](https://github.com/tokio-rs/axum)
- [HeroUI React 组件库](https://heroui.com/)
- [Slint UI 框架](https://slint.dev/)
- [mihomo / Clash Meta](https://github.com/MetaCubeX/mihomo)

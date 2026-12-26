# Device Monitor

面向嵌入式 Linux 设备（Android 手机、开发板等）的**系统监控与硬件控制**平台。通过 **物理屏 GPU 仪表（面板）**、Web 仪表盘、REST API 与 WebSocket 实时推送集中展示 CPU、内存、磁盘、网络、温度、电池、代理（mihomo）与 LLM 网关（XTokenHub）指标，并支持手电筒、屏幕亮度、充电电流/模式、GPU 频率上限、状态 LED、扬声器、振动马达等硬件操作。

> 仓库地址：[github.com/xgd16/device-monitor](https://github.com/xgd16/device-monitor)

---

## 功能概览

### 系统监控

| 模块 | 说明 |
|------|------|
| **CPU** | 总体与各核心使用率、频率、governor、负载均值 |
| **内存** | 物理内存 / Swap 用量与使用率 |
| **磁盘** | 分区容量、inode、I/O 统计、设备类型 |
| **温度** | 遍历 `/sys/class/thermal` 全部传感器 |
| **电池** | 电量、充放电状态、电压/电流/功率/温度、预估剩余时间；USB / 无线 / 未充电三态；学习实际充电上限并给出健康度 |
| **网络** | 网卡状态、IP、累计流量；WiFi / 蓝牙详情；GPS 开关与定位状态 |
| **代理** | mihomo / Clash Meta 状态：控制器、版本、模式、TUN、当前节点与链路、选择方式（手动/自动选择/故障转移/负载均衡）、连接数、累计流量、订阅更新时间；物理屏点 VPN 行弹出「运行模式 + 节点列表」，显示延迟、可一键测试全组延迟，默认按延迟从低到高排序，也可直接切规则/全局/直连与节点 |
| **AI 网关** | XTokenHub 服务状态（`systemctl is-active xtokenhub`） |
| **进程** | 进程列表、详情查看、发送信号终止进程 |
| **日志** | 读取系统日志并支持关键字/级别过滤 |
| **告警** | CPU 高温、内存过高、低电量、电池高温、XTokenHub 离线自动告警并持久化 |
| **终端** | Web 终端（`/ws/terminal`，支持 resize、粘贴、重连）；物理屏终端 App 在面板进程内直接开本机 PTY（root login shell），不经服务端转发 |
| **文件管理** | 列表/网格（图片缩略图）/搜索/上传/下载/编辑/重命名/多选复制移动删除/压缩解压/文件夹大小扫描（单目录、一键全扫、进度与取消） |

### 硬件控制

| 功能 | 实现方式 |
|------|----------|
| 手电筒（白/黄 LED） | sysfs `/sys/class/leds/*:flash/brightness` |
| 屏幕亮度 | sysfs 背光节点 |
| 屏幕开关 | sysfs `bl_power`（熄屏时同步停触摸与面板渲染） |
| 状态 LED | sysfs `/sys/class/leds/white:status/brightness`；可开关、设亮度、与 CPU 使用率联动 |
| 充电电流上限 | sysfs `current_max`，按当前来源限幅（USB 3.6A / 无线 2A） |
| 充电模式 | 仅供电不充电 / 正常充电 |
| GPU 频率上限 | sysfs GPU 调频节点 |
| WiFi 省电 | `iw dev <iface> set power_save` |
| 扬声器 | 音量 / 静音 / 测试音（按可用后端选择 sink） |
| 振动 | 外部 `vibrate` 命令，支持多段模式；`test_vibrate.rs` 提供 ioctl 版测试工具 |
| 释放内存 | `sync` + `/proc/sys/vm/drop_caches`（需 root） |
| mihomo 订阅更新 | 执行 `MIHOMO_FETCH_SUB_SCRIPT`（默认 `/home/user/code/fetch_sub.py`） |

### NFC（Web「NFC」页）

Web 端提供 **NFC** 页（顶栏导航），调用设备上的 NFC 控制器（Mi Mix 3 = NXP PN80T，i2c `3-0028`）：

| 能力 | 实现方式 | 状态 |
|------|----------|------|
| 控制器状态 / 上电下电 | 内核 NFC generic netlink（`/sys/class/nfc/nfc0`，`NFC_CMD_GET_DEVICE` / `DEV_UP` / `DEV_DOWN`） | ✅ |
| 轮询发现卡片 | `NFC_CMD_START_POLL` + `events` 多播（`TARGETS_FOUND` / `TARGET_LOST`），`NFC_CMD_GET_TARGET` 取 UID/ATQA/SAK/ATS | ✅ |
| 读卡（NDEF / 原始页） | `AF_NFC` 原始帧 socket（`connect` 到目标后 `send`/`recv`）；Type 2（NTAG/Ultralight）按 CC+TLV 解析，Type 4（ISO-DEP）走 APDU | ✅ |
| 写卡（NDEF） | Type 2：`WRITE(0xA2)` 写页 4 起；Type 4：`UPDATE BINARY` + 回写 NLEN | ✅ |
| 原始帧控制台 | 任意 hex 帧收发，用于 MIFARE Classic 等需要密钥的高级操作 | ✅ |
| 模仿（监听） | `NFC_CMD_START_POLL` 带 `TM_PROTOCOLS=NFC_DEP` → 目标模式监听 | ⚠️ 仅 NFC-DEP 点对点 |
| 卡模拟（UID） | 用户态直驱芯片：解绑 `nxp-nci_i2c` 后经 `/dev/i2c-3` 直说 NCI，`CORE_SET_CONFIG` 配 `LA_NFCID1(0x33)` 自定义 UID，`RF_SET_LISTEN_MODE_ROUTING` 把 ISO-DEP 路由到主机后 Listen-A 应答 T4T APDU（模拟 T4T NDEF 卡，手机实测可读） | ✅ |
| 模拟发现过的卡片 | 发现列表一键「模拟此卡」带入 UID；读取过 NDEF 的卡片可一键克隆整条 NDEF 消息（`kind=message` 逐字节复制，不重组记录） | ✅ |

已知限制：**MIFARE Classic**（门禁/公交卡常见）的扇区数据需要 CRYPTO1 密钥认证，本页不实现，只做免认证块读取探测；其余操作请用原始帧控制台。卡模拟期间内核 `nfc0` 临时下线（读写/轮询暂不可用），停止后自动重新绑定驱动并恢复上电。模拟发现过的卡片时：MIFARE Classic 只能克隆 UID（CRYPTO1 未实现），ATQA/SAK 与协议族由 ISO-DEP 监听决定，非逐位复刻。

### 物理屏与按键

- **GPU 物理屏仪表**（唯一显示）：`panel/` crate（Slint 1.18 + Skia Vulkan，直驱 KMS，固定竖屏），横向 3 页布局（系统监控 / Token 用量 / 时钟），底栏上滑抽屉提供 App 宫格：**设置**（显示与外观、WiFi/代理/蓝牙/GPS、系统信息与采集间隔、电源；重启/关机/屏幕反转均二次确认）与**终端**（本机 PTY root login shell、自研 VT 渲染、回滚、公共自绘键盘）。触摸操作（切页 / 滑动 / 底栏主题 / 抽屉）。由 `device-monitor-launcher.sh` 拉起，与 API 服务组合为 `device-monitor.service`；面板异常退出自动重拉。
- **按键**：电源键单击 = 屏幕熄灭/点亮（熄屏时面板暂停渲染、触摸屏经 `EVIOCGRAB` 独占停用，采集与 WS 继续）；双击 = 切换白光/黄光手电筒。熄屏后自动 suspend 默认关闭，`power.suspend_on_screen_off` 写 `1` 才启用（见「物理屏仪表（GPU 面板）」）

### 其他

- **WebSocket 实时推送**：按界面刷新间隔推送完整 `SystemOverview` JSON（Web 端可调 **1/3/5/10 秒**，默认 5 秒；物理屏面板每 2 秒拉取最新快照）
- **SQLite 历史存储**：指标快照与告警记录，默认每 30 秒落库、自动清理 7 天前数据
- **Web 前端**：React + HeroUI，暗色/亮色主题，ECharts 趋势图；含 NFC 与历史报表页

---

## 架构

```mermaid
flowchart TB
    subgraph client [客户端]
        Web[Web 浏览器]
        Screen[物理屏 GPU 面板]
        API_Client[API 调用方]
    end

    subgraph server [device-monitor-server :3000]
        Axum[Axum HTTP/WS]
        Collector[collector 采集器]
        Alert[alert 告警引擎]
        Store[(SQLite)]
        Static[static/ 前端静态文件]
        Input[power_key]
    end

    subgraph linux [Linux 内核接口]
        Proc["/proc /sys"]
        Cmd["df / ip / iw / kill"]
        Evdev["/dev/input/event*"]
    end

    Web -->|HTTP /api/*| Axum
    Web -->|WS /ws/realtime| Axum
    Web -->|静态资源| Static
    Screen -->|REST :3000| Axum
    API_Client --> Axum

    Input --> Evdev
    Axum --> Collector
    Collector --> Proc
    Collector --> Cmd
    Axum --> Alert
    Alert --> Store
    Collector -->|每 30s 落库| Store
```

**数据流：**

1. 后台采集循环按 `refresh_secs`（默认 **5 秒**，可调 1/3/5/10）调用 `collect_system_overview()`；熄屏且没有 WS 客户端观察时降到 `SCREEN_OFF_REFRESH_SECS`（默认 30 秒）
2. 结果通过 `watch` channel 广播给 WebSocket 客户端；物理屏面板是独立进程，经 REST 每 2 秒拉取最新快照
3. 采集与落库解耦：默认每 30 秒（`METRICS_PERSIST_SECS`）写入 SQLite；每次采集都会触发告警引擎检查
4. 前端通过 WebSocket 接收实时数据；硬件状态每 2 秒、系统状态卡每 5 秒、其他部分每 10–30 秒 REST 轮询

---

## 技术栈

| 层级 | 技术 |
|------|------|
| 后端 | Rust 2024、Axum 0.8、Tokio、Rusqlite（bundled）、Tracing |
| 物理屏面板 | Slint 1.18 + Skia Vulkan（wgpu，linuxkms 直驱 DRM，libinput 触摸；固定竖屏） |
| 前端 | React 19、TypeScript、Vite、HeroUI v3、Zustand、ECharts、xterm.js；包管理器 **pnpm** |
| 部署 | systemd 服务单元（`device-monitor.service`）、`build.sh` |

---

## 项目结构

```
device-monitor/
├── src/                        # Rust 后端源码
│   ├── main.rs                 # 入口：路由、后台采集、WebSocket
│   ├── api/                    # REST API 处理器
│   ├── collector/              # 系统指标采集（/proc、/sys）
│   │   ├── cpu.rs                  # CPU 指标
│   │   ├── battery.rs / charge.rs  # 电池健康度、充电上限、USB/无线/未充电三态
│   │   ├── hardware.rs             # 手电筒/背光/LED/充电/GPU/扬声器
│   │   ├── mihomo.rs / xtokenhub.rs
│   │   ├── power_key.rs            # 电源键行为
│   │   └── disk.rs / memory.rs / network.rs / process.rs / thermal.rs
│   ├── store/                  # SQLite 持久化
│   ├── alert/                  # 告警引擎
│   ├── nfc/                    # NFC：netlink 控制 / 原始帧收发 / NDEF 编解码 / 常驻服务 / 用户态卡模拟（emulate）
│   └── ws/                     # WebSocket 推送 + PTY 终端
├── device-monitor-web/         # React 前端源码
│   └── src/
│       ├── components/         # 仪表盘卡片组件（含 NfcPanel、ReportsPanel）
│       ├── hooks/              # useWebSocket、useTerminal
│       ├── stores/             # Zustand 状态
│       └── api/                # Axios API 封装
├── static/                     # 前端构建产物（由 Vite 输出，gitignore）
├── scripts/                    # mihomo 订阅脚本、systemd drop-in、CDSP 关闭脚本
├── patches/                    # 内核侧补丁（stmfts 触摸驱动）
├── .opencode/rules/            # 编码规范（Rust / React / 项目指南）
├── panel/                      # 物理屏 GPU 面板（Slint + Skia Vulkan，固定竖屏，独立 crate）
├── Cargo.toml
├── build.sh                    # 构建前端+后端并重启服务
├── device-monitor-launcher.sh  # 启动器：API 常驻 + GPU 面板自动重拉（systemd 调用）
├── setup-permissions.sh        # 硬件 sysfs 权限修复
└── test_vibrate.rs             # 振动马达 ioctl 测试工具（rustc 直接编译）
```

运行时生成、不纳入版本管理的文件（见 `.gitignore`）：`device_monitor.db*`（指标 / 告警 / settings 设置表）、`static/`、`target/`、`node_modules/`、`panel.log`、`api.log`。旧版的 `refresh_secs.txt`、`panel-*.txt`、`battery_*.txt` 会在首次启动时自动导入 settings 表并删除；`rotation.txt` / `panel-orientation.txt` 随横屏模式移除直接清理。

---

## 环境要求

### 后端

- **Rust** 1.88+（edition 2024，使用 let-chains）
- **Linux** 内核，具备 `/proc`、`/sys` 文件系统
- 可选系统命令：`ip` / `iw` / `nmcli`（网络与 WiFi 管理）、`bluetoothctl` / `hciconfig` / `rfkill`（蓝牙）、`pactl` / `amixer`（扬声器）、`gpspipe`（GPS 状态）、`vibrate`（振动）、`df` / `kill` / `dmesg`

### 前端（开发/构建）

- **Node.js** 20.19+ / 22.12+（Vite 8 要求）
- **pnpm** 9+

### 平台说明

部分硬件路径针对**高通 Android/Linux 平台**定制，例如：

- 电池：`/sys/class/power_supply/qcom-battery/`
- 充电器：`/sys/class/power_supply/pmi8998-charger/`
- 无线充电：`/sys/class/power_supply/idt/`（`present` / `online`）
- 背光：`/sys/class/backlight/ae94000.dsi.0/`
- 手电筒：`/sys/class/leds/white:flash`、`yellow:flash`
- 状态 LED：`/sys/class/leds/white:status`

移植到其他设备时需修改 `src/collector/battery.rs`、`src/collector/charge.rs`、`src/collector/hardware.rs` 中的 sysfs 路径。

无线充电没有 udev 事件可监听，`qcom-battery/status` 又可能一直报 `Discharging`，`pmi8998-charger/online` 只代表 USB 输入。所以 `src/collector/charge.rs` 单独起一个 1s 采样线程读 `idt/present` + `idt/online`，连续 2 次采样一致才发布（debounce，滤掉线圈抖动），统一成 `USB 充电 / 无线充电 / 未充电` 三态（同时在线按 USB 算）。`idt` 节点不存在时静默降级为「未充电」，不报错也不影响其他功能。

触摸屏驱动 `stmfts` 使用 `patches/stmfts5-sense-on-and-vendor-reset.patch`（内核侧，不在本仓库构建）：`input_open` / `resume` 补发 `MS_MT_SENSE_ON (0x93)`，`configure` 轮询 `CONTROLLER_READY`，`power_on` 先拉复位再上电。

---

## 快速开始

### 1. 克隆仓库

```bash
git clone git@github.com:xgd16/device-monitor.git
cd device-monitor
```

### 2. 构建并启动（生产模式）

```bash
# 构建前端 → 构建后端 → 重启服务（等价于 pnpm build + cargo build --release + systemctl restart）
./build.sh
```

或分步执行：

```bash
# 前端构建（输出到 static/）
cd device-monitor-web
pnpm install
pnpm build
cd ..

# 后端构建（产出 server / panel / device-monitor-config 三个二进制）
cargo build --release

# 启动（监听 0.0.0.0:3000）
./target/release/device-monitor-server
```

浏览器访问：**http://\<设备IP\>:3000**

### 3. 开发模式

后端监听地址写死为 `0.0.0.0:3000`，而 Vite 默认端口也是 3000、代理指向 3001，两者同时跑会冲突。任选一种方式：

- **改后端端口**：把 `src/main.rs` 里的 `bind` 改成 `0.0.0.0:3001`（与现有 Vite 代理一致），然后：

```bash
# 终端 1：后端
cargo run
# 监听 http://0.0.0.0:3001

# 终端 2：前端热更新
cd device-monitor-web
pnpm install
pnpm dev
# Vite http://0.0.0.0:3000，/api 与 /ws 代理到 3001
```

- **改 Vite**：`vite.config.ts` 里 `server.port` 改为 5173，`proxy` 的 `3001` 改为 `3000`，后端保持默认端口。

---

## 物理屏仪表（GPU 面板）

物理屏显示由独立进程 `panel/` 承担（Slint + Skia Vulkan，直驱 KMS，固定竖屏 540×1170），经本机 REST 轮询服务端数据，触摸交互（切页 / 滑动 / 底栏主题 / 底部上滑打开功能抽屉）：

底栏向上滑可拉出「功能抽屉」（`panel/ui/apps/launcher.slint` + `panel/src/apps/launcher.rs`，App 统一接口与注册表在 `panel/src/apps/mod.rs` 的 `PanelApp` + `REGISTRY`，视图挂载在 `panel/ui/apps/host.slint`）：3 列 App 宫格，首个 App 为「设置」（`panel/ui/apps/settings.slint` + `panel/src/apps/settings/mod.rs`），第二个为「终端」（`panel/ui/apps/terminal.slint` + `panel/src/apps/terminal/{mod,parser}.rs`），第三个为「文件」（`panel/ui/apps/files-{data,app,preview}.slint` + `panel/src/apps/files/{mod,api,demo,highlight,ops}.rs`）。新增 App 只需在 `panel/src/apps/<id>/` 实现 `PanelApp` 并加入 `REGISTRY`，Slint 侧放 `panel/ui/apps/` 并在 `host.slint` 挂载；设置移入抽屉后，主界面横向翻页为 3 页（系统监控 / Token 用量 / 时钟）。

终端 App 直接在面板进程内用 `portable-pty` 打开本机 PTY（不经过 `/ws/terminal`）：默认启动 root login shell（`/bin/bash -l`，`HOME=/root`），自研 VT 解析器（光标/擦除/滚动区/SGR 16/256/真彩色/主备屏/DECCKM/DEC Special Graphics/OSC 跳过/DSR 响应），`TermSpan` 合段渲染 + 常亮块光标，主屏 1000 行回滚；键盘展开 45 行 / 收起 72 行并发 `TIOCSWINSZ`；列数按实测字宽自适应（左对齐 8px 内边距）；打开期间暂停后台 UI 更新；返回或熄屏结束整个 shell 进程组。

公共自绘键盘（`panel/ui/keyboard.slint` 渲染 + `panel/src/keyboard.rs` 控制器，终端与 WiFi 密码框共用同一套交互）：

- **终端布局**：顶排 `Esc / Ctrl / Alt / Tab / ← / ↑ / ↓ / → / Home / End`；字母层底行 `123 / . / - / 空格 / / / 回车`；利用键盘区底部空白的第二排 ``PgUp / PgDn / Del / Fn / | / ~ / ` / \ / _ / 收起``；三层（字母 / 123 符号 / 扩展符号）+ `Fn` 层 `F1–F12` 与导航；`Fn` 键切换 Fn 层，`收起` 直接收起键盘。
- **按压行为**：按下立即高亮并触发一次轻震（`panel/src/haptic.rs` 直驱 `spmi_haptics`，`FF_RUMBLE` 12ms / 20%，不 spawn 外部 `vibrate`）；抬手提交，手指滑出按键取消；整块键盘一个指针层统一命中，多指只跟踪第一触点。
- **长按**：退格 / Delete / 方向键按下即发首键，约 350ms 后每 55ms 连发并保留当时 Ctrl/Alt；字母/标点/数字键约 350ms 弹出候选层（如 q–p 对应 1–0、a–l 对应常用符号），手指滑到候选项高亮、松手提交、滑出取消；Shift 单点一次大写、长按切换大写锁定（`大写锁`）。
- **修饰键**：Ctrl / Alt 粘滞可叠加、再点取消、使用后自动复位；完整 xterm 组合编码（Ctrl/Alt+方向键 `CSI 1;{m}`、Home/End/PgUp/PgDn/Delete、Shift+Tab=`ESC [ Z`、Ctrl+Space=NUL、Alt+Backspace=`ESC DEL`、Alt+字符=ESC 前缀等）。
- **WiFi 密码键盘**使用同一公共键盘组件（主题化布局，无终端专用键），同样支持长按数字/符号候选、退格连发、Shift 长按大写锁定、滑出取消与轻震；保留 `清空`，底部「取消 / 连接」动作按钮不触发键盘震动。

设置 App（抽屉 → 设置）提供的控制：

| 控件 | 行为 |
|------|------|
| 系统与采集间隔 | 系统信息子页显示系统版本/名称、内核、架构、设备型号、主机名、IPv4、面板版本、运行时长、负载、CPU/内存/磁盘/电池摘要；采集间隔 1/3/5/10s 经 `POST /api/system/refresh` 立即生效并持久化 |
| 屏幕反转 | 写入 settings 表 `display.flip`（竖屏 0° / 180°），面板退出由启动器按反转状态重拉（约 5 秒黑屏过渡） |
| 外观主题（深色 / 浅色） | 立即生效，写入 settings 表 `display.theme`（与底栏主题开关同源） |
| 屏幕亮度滑块 | 下限 2%（防止拖到全黑后触摸找不回），经 `POST /api/hardware/brightness` 写背光节点；滑块拖动期间的密集回调由面板侧工作线程按 50ms 归并后下发，成功后写入 settings 表 `display.brightness`，下次启动补下发 |
| 系统信息 | 「系统」卡展示系统版本（`/etc/os-release` 的 `PRETTY_NAME`）、内核版本（`/proc/sys/kernel/osrelease`）、设备型号（DT `model`）、面板版本、IPv4、运行时长与采集间隔。静态信息来自 `GET /api/system/info`，面板启动后拉取一次 |
| WiFi 管理 | 打开全屏 WiFi 操作页：扫描周边网络（SSID / 加密方式 / 频段 / 信号）、点选网络、公共自绘键盘输入密码后连接（与终端共用同一键盘实现：长按符号/数字候选、退格连发、Shift 长按大写锁、轻震；取消/连接按钮不震动）。**只有页面打开时**才调用 `GET /api/network/wifi/scan` 触发一次射频扫描（约 3 秒），关闭页面立即作废在途结果；页面内仅「重新扫描」会再次触发。连接成功后刷新当前连接并只更新列表标记，不再额外扫描；当前连接显示 BSSID / IP，支持「断开」（`POST /api/network/wifi/disconnect`）与「忘记网络」（`POST /api/network/wifi/forget`，页面内二次确认） |
| 蓝牙管理 | 蓝牙子页支持开关、适配器名称/地址、扫描附近设备（约 8 秒，带 RSSI）、配对（Just Works，配对成功自动连接）、连接、断开、忘记设备（二次确认）；接口 `GET /api/network/bluetooth/scan`、`POST /api/network/bluetooth/{pair,connect,disconnect,remove}`。开关状态写入 settings 表 `network.bluetooth_enabled`，开机恢复 |
| GPS 详情 | GPS 子页显示开关、服务状态（gpsd）、定位类型（搜星中 / 2D / 3D）、纬度/经度/海拔/精度/速度；仅子页可见且亮屏时每 2 秒刷新 `GET /api/network/gps`，离开/熄屏停止。切换走 `POST /api/network/gps`，状态写入 `network.gps_enabled` 开机恢复 |
| 代理节点 | 打开 `VpnOverlay`：模式切换、节点选择与延迟测试，新增「更新订阅」（`POST /api/mihomo/subscription/update`，后台线程最长约 1 分钟） |
| 重启 / 关机 | 点击只打开确认层，确认后 `POST /api/system/power`（`{ "action": "reboot" \| "poweroff" }`）。服务端延迟 1.5 秒再执行 `systemctl --no-block`，让面板先显示「正在重启/关机…」；失败时确认层保留并显示错误，可重试 |

GPS / 蓝牙开关记忆：每次切换成功写入 settings 表 `network.gps_enabled` / `network.bluetooth_enabled`，`device-monitor` 服务在开机后恢复一次（`/run/device-monitor/wireless-restored` 标记去重；普通 `systemctl restart` 不会把用户后来改过的状态拽回去）。状态文件缺失（升级后首次运行）时，先把当前实际状态固化为基线；之后的关机/重启都按关机前的开关状态还原。

熄屏语义：电源键 / `POST /api/hardware/screen` 只写背光 `bl_power`（4=灭）。熄屏时服务端对触摸屏 `stmfts` 的 evdev 节点做 `EVIOCGRAB` 独占：事件只进服务端 fd 并被丢弃，libinput 收不到，黑屏下的触摸不会再被面板消费（改亮度 / 主题 / 方向）；亮屏释放 grab 即恢复。**不走 input `inhibited`**：那会让驱动 close/open 并反复切换 FTS5 scan mode（0x00/0xff），可能导致触摸 IC 失效。服务端每 2s 巡检 `bl_power`，外部直接改背光状态也会同步。

启动器每次拉起面板前会兜底写一次 `bl_power=0`（`unblank_backlight`）。面板退出（崩溃 / 设置页切换 / 服务重启 / `pkill`）时 DRM 关掉 CRTC，msm 驱动会把 `bl_power` 置 4，而新面板实例只做渲染、从不 unblank 背光 —— 不兜底就会出现「面板进程在跑、画面也在画，但屏幕全黑」。

熄屏后自动 suspend：默认**关闭**，执行 `device-monitor-config set power.suspend_on_screen_off 1` 才启用。`set_screen_power(false)` 会启动一个 3 秒延迟任务，确认屏幕仍灭且 `device-monitor-panel` 进程存在后执行一次 `systemctl suspend -i`（需要 root 的 polkit 规则，示例见 `scripts/10-systemd-logind-root-ignore-inhibitors.rules`）；失败只记录、不重试，避免 resume 后立刻再次 suspend 的循环。面板进程缺失时会跳过，避免「黑屏 + 睡眠」卡死。

未使用的 CDSP 可在开机后停掉（modem 不能停：停掉后 ath10k 会报 `-108` 且 WiFi 数据面失效；ADSP 负责音频；SLPI 被 `hexagonrpcd-sdsp` 使用）。`scripts/disable-cdsp.service` 会在 `multi-user.target` 后把 `cdsp` remoteproc 置为 `offline`，需要时手动 `echo start > /sys/class/remoteproc/remoteproc1/state` 恢复。

```bash
# 构建服务端 + 面板（两个 crate 都在 workspace 默认成员里，一条命令编完）
cargo build --release

# 设备上运行（由 device-monitor-launcher.sh 自动拉起，一般不需要手工执行）
SLINT_SCALE_FACTOR=2 SLINT_KMS_ROTATION=0 ./target/release/device-monitor-panel

# macOS 预览（winit 窗口）
cargo run -p device-monitor-panel -- --demo
```

生产环境由 `device-monitor-launcher.sh` 启动：① API 常驻（:3000，面板与 Web 的数据源）；② Slint GPU 面板（唯一显示，异常退出 5 秒自动重拉）。启动前会解绑内核 framebuffer 控制台（fbcon），避免 console 重画盖掉面板画面。启动器可用的环境变量：

| 变量 | 说明 | 默认 |
|------|------|------|
| `SLINT_SCALE_FACTOR` | 面板缩放（2 → 逻辑 540x1170） | `2` |

服务进程本身不接受命令行参数。

---

## 硬件权限配置

硬件控制需要 sysfs 节点写权限。以 root 执行：

```bash
sudo ./setup-permissions.sh
```

脚本内容（`chmod 666`）：

- 手电筒 LED：`white:flash/brightness`、`yellow:flash/brightness`
- 状态 LED：`white:status/brightness`
- 背光：`ae94000.dsi.0/brightness`、`bl_power`
- 充电：`pmi8998-charger/current_max`、`status`（缺失时跳过）
- GPU：`devfreq/5000000.gpu/max_freq`、`min_freq`（缺失时跳过）

释放内存（`clear-memory`）额外需要 **root** 权限写入 `/proc/sys/vm/drop_caches`。

振动功能依赖系统中的 `vibrate` 命令，或使用 `test_vibrate` 工具直接通过 ioctl 驱动：

```bash
rustc test_vibrate.rs -o test_vibrate
sudo ./test_vibrate 500   # 振动 500ms
```

---

## systemd 部署（当前使用）

系统上以 `device-monitor.service` 常驻运行，工作目录 `device-monitor`，启动器为
`device-monitor-launcher.sh`（API 常驻 + Slint GPU 面板，面板异常退出自动重拉）。

```bash
# 构建前端 + 后端
./build.sh

# 或分步执行
cd device-monitor-web && pnpm install && pnpm build && cd ..
cargo build --release   # server / panel / device-monitor-config 一起产出

# 重启服务
sudo systemctl restart device-monitor
journalctl -u device-monitor -f      # 面板日志见 panel.log，服务日志见 api.log
```

附带的三个 drop-in（`/etc/systemd/system/device-monitor.service.d/`，仓库副本见 `scripts/systemd/`）：

- `wait-for-network.conf` — 不依赖任何网络目标（`After`/`Wants` 里没有 `network-online.target`/`network.target`）。面板只依赖本机 API（`127.0.0.1:3000`）与 sysfs，WiFi 卡片每 10 秒轮询、连上后自动回填；去掉网络门槛后服务在 `basic.target` 就能起，且 WiFi 没连上也不会阻塞首屏。
- `priority.conf` — 开机把面板排到其它设备服务前面（`Before=` 一票 `multi-user.target` 服务），并给 `Nice=-10 / CPUWeight=10000 / IOWeight=10000`，避免开机抢 CPU/IO 拖慢面板首帧。
- `launcher.conf` — 改用启动器、输出写入 journal（写 tty1 会触发 fbcon 重画，盖掉面板）。

---

## API 文档

所有 REST 接口前缀为 `/api`，统一响应格式：

```json
// 成功
{ "code": 0, "data": { ... } }

// 失败
{ "code": -1, "error": "错误信息" }
```

### 系统指标

| 方法 | 路径 | 说明 |
|------|------|------|
| GET | `/api/system/overview` | 完整系统概览（后台采集的最新快照） |
| GET | `/api/system/info` | 静态系统信息：`os_pretty` / `os_name` / `os_version` / `kernel` / `arch` / `model` / `hostname`（面板「设置 → 系统」展示） |
| GET | `/api/system/refresh` | 当前界面刷新间隔与可选项（秒） |
| POST | `/api/system/refresh` | 设置刷新间隔，`body: { "secs": 1\|3\|5\|10 }`；立即改变采集心跳（WS 推送、DRM 屏跟随），持久化到 settings 表 `ui.refresh_secs` |
| POST | `/api/system/power` | 重启 / 关机，`body: { "action": "reboot" \| "poweroff" }`；1.5 秒后执行 `systemctl --no-block`，同一时间只接受一个电源操作 |
| GET | `/api/cpu` | CPU 使用率与频率（返回采集快照，避免插入采样污染差分） |
| GET | `/api/cpu/governor` | 当前 governor 与可用策略 |
| POST | `/api/cpu/governor` | 设置 governor，`body: { "governor": "schedutil" }` |
| GET | `/api/cpu/frequency` | CPU 频率信息 |
| POST | `/api/cpu/low-power` | 低频省电模式，`body: { "max_freq": 1000000 }`（kHz，可选；不传则取最低可用频率） |
| POST | `/api/cpu/normal` | 恢复正常模式 |
| GET | `/api/memory` | 内存与 Swap |
| GET | `/api/disk` | 磁盘分区与 I/O |
| GET | `/api/thermal` | 温度传感器列表 |
| GET | `/api/battery` | 电池状态（含 `charge_source` / `charge_label` 三态、`effective_max_pct` / `display_capacity_pct` / `is_degraded` / `at_charge_limit`） |
| GET | `/api/network` | 网络接口列表 |
| GET | `/api/network/wifi` | WiFi 连接信息 |
| GET | `/api/network/wifi/scan` | 主动扫描周边 WiFi（`nmcli dev wifi list --rescan yes`，约 3 秒；仅为面板 WiFi 操作页按需调用）。返回 `ssid` / `bssid` / `signal`（0–100 百分比）/ `security` / `secure` / `frequency_mhz` / `channel` / `band` / `in_use` / `saved`，同 SSID 已去重取最强信号，按信号降序 |
| POST | `/api/network/wifi/connect` | 连接 WiFi，`body: { "ssid": "...", "password": "..." }`；密码留空时优先激活同 SSID 的已保存配置，开放网络可省略密码。最长等待 45 秒（DHCP），失败返回 nmcli 错误文本 |
| POST | `/api/network/wifi/disconnect` | 断开当前 wlan0 的 WiFi 连接（`nmcli connection down`） |
| POST | `/api/network/wifi/forget` | 忘记网络：删除该 SSID 的所有 NM 配置，`body: { "ssid": "..." }` |
| GET | `/api/network/bluetooth` | 蓝牙适配器信息（powered/discovering/address/name）与已知设备列表（paired/connected/trusted/rssi） |
| POST | `/api/network/bluetooth` | 开关蓝牙，`body: { "enabled": true }`。优先 BlueZ `bluetoothctl power on/off`；BlueZ 未接管适配器时退回 `hciconfig hci0 up/down` + `rfkill unblock/block bluetooth`。状态写入 settings 表 `network.bluetooth_enabled`，开机时按上次关机前的状态恢复 |
| GET | `/api/network/bluetooth/scan` | 扫描附近蓝牙设备约 8 秒，返回最新适配器信息与设备列表（含 RSSI） |
| POST | `/api/network/bluetooth/pair` | 配对并 trust，`body: { "address": "AA:BB:..." }`（`--agent NoInputNoOutput`，Just Works） |
| POST | `/api/network/bluetooth/connect` | 连接已配对设备，`body: { "address": "..." }` |
| POST | `/api/network/bluetooth/disconnect` | 断开设备，`body: { "address": "..." }` |
| POST | `/api/network/bluetooth/remove` | 忘记（移除）设备，`body: { "address": "..." }` |
| GET | `/api/network/gps` | GPS 开关与定位状态：`enabled`（`perseus-gps.service`）、`gpsd`、`mode`（TPV：0 未知 / 1 无定位 / 2 2D / 3 3D）与 `lat` / `lon` / `alt` / `epx` / `epy` / `speed` |
| POST | `/api/network/gps` | 开关 GPS，`body: { "enabled": true }`。执行 `perseus-gps on/off`（lhd → glgps → gpsd）；关闭时同时 `systemctl disable perseus-gps`。状态写入 settings 表 `network.gps_enabled`，开机时按上次关机前的状态恢复 |
| GET | `/api/history/metrics` | 历史指标时间序列。查询参数 `range=1h\|6h\|24h\|7d`（默认 1h）、`max_points`（默认 500，会被夹到 50–2000）。返回 `timestamps` 与 `cpu_usage`、`memory_percent`、`memory_used_mb`、`load_1/5/15`、`battery_capacity`、`battery_power_w`、`thermal_max`、`process_count`、`network_rx_kbps`、`network_tx_kbps` 等序列，以及 `count`、`range`、`from`、`to` |

### 进程管理

| 方法 | 路径 | 说明 |
|------|------|------|
| GET | `/api/process` | 进程列表（按内存降序） |
| GET | `/api/process/{pid}` | 进程详情 |
| POST | `/api/process/{pid}/kill` | 发送信号，`body: { "signal": "TERM" }` |

支持的 signal：`TERM`、`KILL`、`STOP`、`CONT`、`HUP`、`USR1`、`USR2`

### 日志

| 方法 | 路径 | 说明 |
|------|------|------|
| GET | `/api/logs` | 查询参数：`lines`、`keyword`、`level` |

日志来源优先级：`/var/log/messages` → `/var/log/syslog` → `dmesg`

### 告警

| 方法 | 路径 | 说明 |
|------|------|------|
| GET | `/api/alerts` | 最近 50 条告警 |
| GET | `/api/alerts/config` | 告警阈值配置（返回默认值） |
| PUT | `/api/alerts/config` | 校验并回显阈值，**当前不会同步到运行中的告警引擎**（TODO） |

阈值字段与默认值：

| 字段 | 默认值 | 说明 |
|------|--------|------|
| `cpu_temp_threshold` | 70.0 | 最高温度阈值（°C） |
| `memory_threshold` | 90.0 | 内存使用率（%） |
| `disk_threshold` | 90.0 | 磁盘使用率（%，当前未参与判定） |
| `battery_low_threshold` | 15 | 低电量（%，非充电状态） |
| `battery_temp_threshold` | 45.0 | 电池温度（°C） |

另有 XTokenHub 服务离线告警。同类告警冷却时间：**300 秒**。

### 硬件控制

| 方法 | 路径 | 请求体 | 说明 |
|------|------|--------|------|
| GET | `/api/hardware` | — | 当前硬件状态（手电筒、状态 LED、CPU 联动、亮度、屏幕、充电（USB / 无线 / 未充电三态）、GPU、WiFi 省电、扬声器） |
| POST | `/api/hardware/flashlight` | `{ "led": "white", "on": true }` | 手电筒 |
| POST | `/api/hardware/brightness` | `{ "percent": 80 }` | 屏幕亮度 0–100 |
| POST | `/api/hardware/screen` | `{ "on": true }` | 屏幕背光开关 |
| POST | `/api/hardware/screen/toggle` | — | 切换屏幕背光 |
| POST | `/api/hardware/vibrate` | `{ "duration_ms": 500 }` | 振动一次 |
| POST | `/api/hardware/vibrate/pattern` | `{ "segments": [{ "duration_ms": 200, "strong_pct": 100, "weak_pct": 0 }], "repeat": false }` | 多段振动模式 |
| POST | `/api/hardware/vibrate/stop` | — | 停止振动 |
| POST | `/api/hardware/status-led` | `{ "on": true, "percent": 50 }`（两项均可选） | 状态 LED |
| POST | `/api/hardware/cpu-status-led-link` | `{ "enabled": true }` | CPU 使用率联动状态 LED 亮度 |
| POST | `/api/hardware/charge-current` | `{ "microamps": 1000000 }` | 充电电流上限（µA）；按当前来源限幅：USB ≤ 3.6A、无线 ≤ 2A，超限直接报错 |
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
| GET | `/api/nfc/status` | — | 控制器状态、轮询/监听状态、安全单元、能力矩阵（含各项不可用原因） |
| GET | `/api/nfc/tags` | — | 已发现卡片列表（UID 冒号分隔、协议、ATQA/SAK/ATS、技术类型、是否已离开） |
| GET | `/api/nfc/events` | `?limit=50` | 最近事件（发现卡片 / 卡片离开 / 监听激活 / 原始帧 / 错误） |
| POST | `/api/nfc/power` | `{ "up": true }` | 控制器上电 / 下电 |
| POST | `/api/nfc/poll` | `{ "action": "start", "protocols": ["iso14443a","mifare","nfc_dep"] }` | 开始/停止轮询（`protocols` 省略 = 全选） |
| POST | `/api/nfc/listen` | `{ "action": "start" }` | 开启/关闭 NFC-DEP 监听（点对点目标模式，非卡模拟） |
| POST | `/api/nfc/read` | `{ "target_index": 1, "protocol": "mifare", "mode": "ndef" }` | 读取 NDEF；`mode: "pages"` 时按 `start_page`/`page_count` 转储原始页 |
| POST | `/api/nfc/write` | `{ "target_index": 1, "kind": "text", "value": "你好", "lang": "zh" }` | 写入 NDEF（`kind`: `text` / `uri` / `raw`） |
| POST | `/api/nfc/raw` | `{ "target_index": 1, "protocol": "mifare", "tx_hex": "3000", "timeout_ms": 800 }` | 原始帧收发（返回 tx/rx/耗时/错误） |
| GET | `/api/nfc/emulate` | — | 卡模拟状态与事件（running / active / uid / ndef_hex / 最近事件） |
| POST | `/api/nfc/emulate` | `{ "action": "start", "uid": "db4c1b5a", "kind": "text", "value": "你好", "lang": "zh" }` | 开始/停止 UID 卡模拟（`kind`: `text` / `uri` / `raw` / `message`，`message` = `raw_hex` 整条 NDEF 消息逐字节克隆）；模拟期间其它 NFC 接口返回互斥错误 |

协议名取值：`jewel` / `mifare` / `felica` / `iso14443a` / `nfc_dep` / `iso14443b` / `iso15693`。

### 代理

| 方法 | 路径 | 说明 |
|------|------|------|
| GET | `/api/mihomo/options` | 物理屏节点弹窗数据：当前模式、顶层策略组、当前选择与组内全部可选成员（策略组附带最终叶子） |
| POST | `/api/mihomo/mode` | 切换运行模式，body `{ "mode": "rule" \| "global" \| "direct" }`（mihomo `PATCH /configs`） |
| POST | `/api/mihomo/delay` | 触发当前顶层策略组测速（mihomo `GET /group/{group}/delay`，3s/节点），返回带最新延迟并已排序依据的 options |
| POST | `/api/mihomo/select` | 在策略组里选节点，body `{ "group": "Proxy", "name": "..." }`；服务端校验节点在组内后调用 mihomo `PUT /proxies/{group}` |
| POST | `/api/mihomo/subscription/update` | 执行订阅更新脚本（`MIHOMO_FETCH_SUB_SCRIPT`，默认 `/home/user/code/fetch_sub.py`），返回脚本输出与上次更新时间 |

### 数据库管理

| 方法 | 路径 | 说明 |
|------|------|------|
| GET | `/api/database/stats` | 记录数与时间范围 |
| POST | `/api/database/cleanup` | 手动清理超过保留期（`RETENTION_DAYS`，默认 7 天）的数据并回收空间（VACUUM + WAL checkpoint） |

### 文件管理

| 方法 | 路径 | 说明 |
|------|------|------|
| GET | `/api/files/list?path=` | 列目录（默认 `/`） |
| GET | `/api/files/stat?path=` | 文件/目录元信息 |
| GET | `/api/files/read?path=&offset=&limit=` | 读取文件（默认 256KB，最大 1MB）；返回 `total_size` / `read_size` / `truncated`；含 NUL 返回 `is_binary`，仅个别非法 UTF-8 字节返回 `encoding=utf-8-lossy`（可看不可编辑） |
| PUT | `/api/files/write` | 写文本文件，`body: { "path", "content", "create"?, "expected_size"? }`；`expected_size` 与磁盘不一致时拒绝覆盖，临时文件 + rename 原子写 |
| POST | `/api/files/upload` | multipart 上传，`path` + `file` 字段；流式落盘，单请求上限 4GB |
| GET | `/api/files/download?path=&inline=` | 文件流；`inline=true/1` 内嵌预览（正确 MIME / RFC 5987 中文名）；支持单段 `Range`（206） |
| GET | `/api/files/thumb?path=&size=` | 图片缩略图（JPEG，磁盘缓存，默认 240、最大 1024；视频/HEIC 返回 415） |
| POST | `/api/files/mkdir` | 创建目录，`body: { "path" }` |
| POST | `/api/files/rename` | 重命名，`body: { "from", "to" }` |
| POST | `/api/files/move` | 移动，`body: { "from", "to" }` |
| POST | `/api/files/copy` | 复制文件，`body: { "from", "to" }` |
| DELETE | `/api/files/delete?path=&recursive=` | 删除文件或目录 |
| POST | `/api/files/compress` | 压缩，`body: { "paths": [...], "output": "/path/a.zip", "format": "zip\|7z\|rar" }` |
| POST | `/api/files/extract` | 解压，`body: { "path": "/path/a.zip", "dest": "/path/out", "overwrite"? }` |
| POST | `/api/files/dirsize/scan` | 启动目录大小扫描，`body: { "root": "/当前目录", "paths": ["/dir/a", "/dir/b"] }`；返回 `job`，已有任务运行时返回同一 `job` 且 `adopted: true` |
| GET | `/api/files/dirsize/status?job=` | 扫描进度与结果：`state`（running/done/cancelled/error）、`scanned`/`total`、实时 `bytes`/`files`、`sizes` 映射 |
| POST | `/api/files/dirsize/cancel` | 取消扫描，`body: { "job"?: "..." }`；任务会尽快在安全检查点退出 |

> 文件夹大小扫描在后台任务里递归统计，跳过 symlink 和 `/proc`、`/sys`、`/dev`，权限错误计数后继续；单次"全扫"最多 5000 个顶层目录。离开文件页会自动取消未完成的任务。

压缩格式说明：

| 格式 | 压缩 | 解压 |
|------|------|------|
| zip | 纯 Rust（内置） | 纯 Rust（内置） |
| 7z | 纯 Rust（sevenz-rust） | 纯 Rust（内置） |
| rar | 需系统 `rar` 命令 | 需系统 `unrar` 或 `7z` 命令 |

路径经 `canonicalize` 规范化，防止 `../` 穿越；可访问完整文件系统。

---

## WebSocket

### 实时指标

**端点：** `ws://<host>:3000/ws/realtime`

连接后，每当后台完成一次采集（默认 5 秒，随 `refresh_secs` 可调；熄屏且无人观看时 30 秒），服务端推送一条 JSON 文本消息，结构与 `SystemOverview` 一致：

```json
{
  "cpu": { "overall_usage": 12.5, "cores": [ ... ], "busy_cores": 0.6, "online_cores": 4 },
  "memory": { "total_mb": 5542, "used_mb": 858, "usage_percent": 15.5, ... },
  "thermal": [ ... ],
  "battery": { "capacity": 85, "status": "Discharging", "power_w": 2.7, "effective_max_pct": 99, "is_degraded": false, ... },
  "network": [ ... ],
  "mihomo": { "available": true, "mode": "rule", "root_group": "Proxy", "active_group": "自动选择",
               "selection": "auto", "selection_label": "自动选择", "active_proxy": "...", "connection_count": 12, ... },
  "xtokenhub": { "available": true, "status": "active", "error": "" },
  "uptime": 86400.0,
  "load_avg": [0.5, 0.3, 0.2],
  "process_count": 256,
  "timestamp": 1718366400
}
```

前端断线后每 **3 秒**自动重连。

### Web 终端

**端点：** `ws://<host>:3000/ws/terminal`

每个连接独立 PTY shell 会话（默认 `$SHELL` 或 `/bin/sh`）。每个客户端 IP 最多 **5** 个并发会话，180 秒收不到任何客户端消息（含心跳）会主动断开并回收 PTY。

**协议：**

| 方向 | 类型 | 说明 |
|------|------|------|
| 客户端 → 服务端 | Binary | 键盘/粘贴输入（原始字节） |
| 客户端 → 服务端 | Text JSON | `{"type":"resize","cols":80,"rows":24}` 调整尺寸；`{"type":"ping"}` 心跳（前端每 20 秒一次） |
| 服务端 → 客户端 | Binary | PTY 输出 |
| 服务端 → 客户端 | Text JSON | `{"type":"pong"}` 心跳应答；`{"type":"exit","code":0}` shell 退出时 |

---

## 数据存储

- 数据库文件：`device_monitor.db`（运行目录下，已在 `.gitignore` 排除，WAL 模式）
- **metrics 表**：每次采集的完整 `SystemOverview` JSON 快照（实测约 3.3 KB/行，其中 thermal 的 23 个传感器占约 1.4 KB、network 占约 0.8 KB）
- **落库间隔**默认 **30 秒**（`METRICS_PERSIST_SECS` 可调）：约 2 900 行/天，7 天约 60 MB。改回 5 秒即 1.7 万行/天、7 天约 370 MB —— 库体积由「行大小 × 落库频率」决定，与保留天数无关
- **alerts 表**：告警记录（level、title、message）
- 自动清理：后台任务每小时删除超过保留期（`RETENTION_DAYS`，默认 **7 天**）的 metrics 和 alerts，随后 `VACUUM` 并 `PRAGMA wal_checkpoint(TRUNCATE)` 回收库与 WAL
- **settings 表**：`key` / `value` / `updated_at` 三列，统一存运行时设置与少量持久状态（界面刷新间隔、屏幕反转、主题、亮度、熄屏 suspend、GPS/蓝牙开关记忆、电池容量学习状态）
- 电池状态与容量学习在 settings 表的 `battery.*` 键下；界面刷新间隔在 `ui.refresh_secs`，由 `POST /api/system/refresh` 写入
- 旧版的 `refresh_secs.txt`、`rotation.txt`、`panel-*.txt`、`battery_*.txt` 会在服务或面板首次启动时自动导入并删除；可用 `device-monitor-config` 查看/修改：

```bash
target/release/device-monitor-config list
target/release/device-monitor-config get display.flip
target/release/device-monitor-config set power.suspend_on_screen_off 1
```

> 升级提示：迁移是一次性的，旧文件导入成功后立即删除；请把 server / panel / device-monitor-config 三个二进制一起更新，避免新旧版本混用。

> WAL 模式下 `VACUUM` 会先整库重写进 WAL 再 checkpoint，清理后短时间内 WAL 可达库大小量级；清理任务已自动补一次 `wal_checkpoint(TRUNCATE)`，需要立刻回收空间时直接 `POST /api/database/cleanup`。

---

## 环境变量

| 变量 | 说明 | 默认值 |
|------|------|--------|
| `RUST_LOG` | Rust 日志级别 | `info` |
| `DEVICE_MONITOR_DB` | 数据库路径（指标 / 告警 / 设置共用；相对路径按进程工作目录解析） | `device_monitor.db` |
| `RETENTION_DAYS` | 历史数据保留天数 | `7` |
| `METRICS_PERSIST_SECS` | 指标落库间隔（秒）；不影响实时采集（由 `refresh_secs` 控制） | `30` |
| `SCREEN_OFF_REFRESH_SECS` | 熄屏且无 WS 客户端时的采集间隔（秒，最小 5） | `30` |
| `MIHOMO_CONTROLLER` | mihomo 控制器地址（外置控制器，非本机也可） | `http://192.168.1.110:9090` |
| `MIHOMO_FETCH_SUB_SCRIPT` | 订阅更新脚本路径 | `/home/user/code/fetch_sub.py` |
| `BATTERY_EFFECTIVE_MAX_PCT` | 强制指定电池实际上限 SOC（跳过学习） | 未设置 |
| `SHELL` | Web 终端默认 shell | `/bin/sh` |
| `LANG` / `LC_ALL` | 服务/面板字符集；启动器固定为 `zh_CN.UTF-8` | 系统默认（手工启动） |

启动器另有 `SLINT_SCALE_FACTOR`，见「物理屏仪表（GPU 面板）」。

示例：

```bash
RUST_LOG=debug ./target/release/device-monitor-server
```

---

## 命令行参数

服务进程无命令行参数；物理屏面板为独立二进制，支持 `--demo`（macOS 预览）、`--page <0-2>`（直达第 1–3 页）、`--launcher` / `--settings` / `--terminal`（预览直达对应入口）。

---

## 常见问题

### 前端页面空白

确认已执行 `pnpm build`，且 `static/index.html` 存在。后端通过 `ServeDir` 托管 `static/` 目录。

### 物理屏画面被控制台日志盖掉 / 黑屏

面板直驱 KMS 要求内核 framebuffer 控制台（fbcon）处于解绑状态，`device-monitor-launcher.sh` 会自动处理；面板自身日志见 `panel.log`。

### 硬件控制返回权限错误

以 root 运行 `setup-permissions.sh`，或检查 sysfs 节点路径是否与你的设备匹配。

### WiFi 信息为空

确认存在 `wlan0` 接口且已安装 `iw` 工具。不同设备网卡名称可能不同，需修改 `src/collector/network.rs`。

### 开发模式 API 请求失败

检查 Vite 代理端口是否与后端监听端口一致（见「开发模式」说明）。

### 数据库越来越大

`metrics` 表逐条存整份概览 JSON，体积 ≈ **行大小（约 3.3 KB）× 落库频率 × 保留天数**，所以先确认是"清理没跑"还是"本来就这么大"：

```bash
# 记录数与时间跨度：oldest_metric/newest_metric 差值应 ≤ 保留天数
curl -s http://127.0.0.1:3000/api/database/stats
# 清理任务是否在跑（每小时一行）
grep -a 数据清理 api.log || journalctl -u device-monitor | grep 数据清理
```

> 服务由 `device-monitor-launcher.sh` 拉起时，其 stdout/stderr 被重定向到 `api.log`（追加写），所以服务自身的日志（含清理记录）在那里；`journalctl` 只有启动器输出的几行。

跨度正常就说明清理在跑，体积问题出在落库频率：调大 `METRICS_PERSIST_SECS`（如 60），或直接 `POST /api/database/cleanup` 立刻回收。

> 启动日志会打印生效配置，例如 `历史数据：每 30 秒落库，保留 7 天`。

---

## 许可证

本项目源码仅供学习与个人使用。部署到生产环境前请评估安全影响（进程 kill、内存清理、硬件控制、**Web 终端**、**文件管理**等接口无鉴权，等同于 shell 级访问权限）。

---

## 相关链接

- [Axum Web 框架](https://github.com/tokio-rs/axum)
- [HeroUI React 组件库](https://heroui.com/)
- [Slint UI 框架](https://slint.dev/)

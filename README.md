# Device Monitor

面向嵌入式 Linux 设备（Android 手机、开发板等）的**系统监控与硬件控制**平台。通过 **物理屏 GPU 仪表（面板）**、Web 仪表盘、REST API 与 WebSocket 实时推送集中展示 CPU、内存、磁盘、网络、温度、电池、代理（mihomo）与 LLM 网关（XTokenHub）指标，并支持手电筒、屏幕亮度、充电电流/模式、GPU 频率上限、状态 LED、扬声器、振动马达等硬件操作。

> 仓库地址：[github.com/xgd16/device-monitor](https://github.com/xgd16/device-monitor)

---

## 功能概览

### 系统监控

| 模块 | 说明 |
|------|------|
| **CPU** | 总体与各核心使用率、频率、governor、负载均值；大核自动调度（见下） |
| **内存** | 物理内存 / Swap 用量与使用率 |
| **磁盘** | 分区容量、inode、I/O 统计、设备类型 |
| **温度** | 遍历 `/sys/class/thermal` 全部传感器 |
| **电池** | 电量、充放电状态、电压/电流/功率/温度、预估剩余时间；学习实际充电上限并给出健康度 |
| **网络** | 网卡状态、IP、累计流量；WiFi / 蓝牙详情；GPS 开关与定位状态 |
| **代理** | mihomo / Clash Meta 状态：控制器、版本、模式、TUN、当前节点与链路、连接数、累计流量、订阅更新时间 |
| **AI 网关** | XTokenHub 服务状态（`systemctl is-active xtokenhub`） |
| **进程** | 进程列表、详情查看、发送信号终止进程 |
| **日志** | 读取系统日志并支持关键字/级别过滤 |
| **告警** | CPU 高温、内存过高、低电量、XTokenHub 离线自动告警并持久化 |
| **终端** | Web 终端（PTY shell），支持多 Tab、resize、粘贴 |
| **文件管理** | 浏览/上传/下载/编辑/重命名/移动/复制/删除/压缩/解压 |

### CPU 大核自动调度

`collector/cpu_power.rs` 按「等效繁忙核心数」`demand_cores`（与在线核数无关的绝对负载）自动上下线大核，并按 5 秒采集节拍决策：

| 条件 | 动作 |
|------|------|
| `demand >= 3.2` 核 | 开满 4 个大核（4–7 号核） |
| `demand >= 2.4` 核 | 开 2 个大核 |
| `demand <= 2.0` 核 | 关闭全部大核 + 小核限频 |
| `2.0 ~ 2.4` 核 | 滞回带，维持现状 |
| 温度 `>= 75°C` | 只允许降档或维持，禁止升档 |

升档立即生效，降档需等保持期（6 × 5s = 30s）归零；所有 sysfs 写入后回读校验，写失败或内核静默丢弃时记 warn 并保持状态不变。

### 硬件控制

| 功能 | 实现方式 |
|------|----------|
| 手电筒（白/黄 LED） | sysfs `/sys/class/leds/*:flash/brightness` |
| 屏幕亮度 | sysfs 背光节点 |
| 屏幕开关 | sysfs `bl_power`，或面板 DPMS（物理屏仪表运行时） |
| 状态 LED | sysfs `/sys/class/leds/white:status/brightness`；可开关、设亮度、与 CPU 使用率联动 |
| 充电电流上限 | sysfs `current_max`（含有线/无线两档） |
| 充电模式 | 仅供电不充电 / 正常充电 |
| GPU 频率上限 | sysfs GPU 调频节点 |
| WiFi 省电 | `iw dev <iface> set power_save` |
| 扬声器 | 音量 / 静音 / 测试音（按可用后端选择 sink） |
| 振动 | 外部 `vibrate` 命令 / input 子系统 ioctl，支持多段模式 |
| 释放内存 | `sync` + `/proc/sys/vm/drop_caches`（需 root） |
| mihomo 订阅更新 | 执行 `MIHOMO_FETCH_SUB_SCRIPT`（默认 `/home/user/code/fetch_sub.py`） |

### NFC（Web「NFC」页）

Web 端新增 **NFC** 页（顶栏导航），调用设备上的 NFC 控制器（Mi Mix 3 = NXP PN80T，i2c `3-0028`）：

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

- **GPU 物理屏仪表**（唯一显示）：`panel/` crate（Slint 1.18 + femtovg，直驱 KMS/GLES），四页卡片布局（系统监控 / Token 用量 / 时钟 / 设置；设置页含显示方向 / 屏幕反转 / 外观主题 / 屏幕亮度滑块 / WiFi 管理 / 蓝牙开关 / GPS 开关 / 系统与电源），触摸操作（切页 / 滑动 / 底栏主题）。设置页的 **重启 / 关机** 按钮均会先弹二次确认层，确认后经 `POST /api/system/power` 交给 systemd。由 `device-monitor-launcher.sh` 拉起，与 API 服务组合为 `device-monitor.service`；面板异常退出自动重拉。
- **按键**：电源键单击 = 屏幕熄灭/点亮（熄屏时面板暂停渲染、触摸屏经 `EVIOCGRAB` 独占停用，采集与 WS 继续；熄屏 3 秒后自动进入 suspend），双击 = 切换白光/黄光手电筒；音量上双击 = 翻转屏幕横向朝向（落盘 `rotation.txt`，面板重启后生效）
- 旧 DRM/KMS 直绘（`--screen`）与 kmscon/ASCII 字符 TUI（`--tui`）渲染器及其回退链已于 2026-09-27 移除

### 其他

- **WebSocket 实时推送**：按界面刷新间隔推送完整 `SystemOverview` JSON（Web 端可调 **1/3/5/10 秒**，默认 5 秒；物理屏面板按同一刷新间隔取值）
- **SQLite 历史存储**：指标快照与告警记录，默认每 30 秒落库、自动清理 7 天前数据
- **Web 前端**：React + HeroUI，暗色/亮色主题，ECharts 趋势图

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
        Input[power_key / hotkeys]
    end

    subgraph linux [Linux 内核接口]
        Proc["/proc /sys"]
        Cmd["df / ip / iw / kill"]
        Evdev["/dev/input/event*"]
    end

    Web -->|HTTP /api/*| Axum
    Web -->|WS /ws/realtime| Axum
    Web -->|静态资源| Static
    Screen -->|REST + WS :3000| Axum
    API_Client --> Axum

    Input --> Evdev
    Axum --> Collector
    Collector --> Proc
    Collector --> Cmd
    Axum --> Alert
    Alert --> Store
    Collector -->|每 5s| Store
```

**数据流：**

1. 后台任务每 **5 秒**调用 `collect_system_overview()` 采集系统指标
2. 结果通过 `watch` channel 广播给 WebSocket 客户端；物理屏面板是独立进程，经 REST + WebSocket 从本机 API 取数
3. 同时写入 SQLite，并触发告警引擎检查；大核调度按同一份负载数据决策
4. 前端通过 WebSocket 接收实时数据，硬件状态/GPU 每 2 秒、系统状态卡每 5 秒、其他部分每 10–30 秒 REST 轮询

---

## 技术栈

| 层级 | 技术 |
|------|------|
| 后端 | Rust 2024、Axum 0.8、Tokio、Rusqlite（bundled）、Tracing |
| 物理屏面板 | Slint 1.18 + femtovg（GLES 渲染，linuxkms 直驱 DRM，libinput 触摸） |
| 前端 | React 19、TypeScript、Vite、HeroUI v3、Zustand、ECharts、xterm.js；包管理器 **pnpm** |
| 部署 | systemd 服务单元（`device-monitor.service`）、`build.sh` |

---

## 项目结构

```
device-monitor/
├── src/                        # Rust 后端源码
│   ├── main.rs                 # 入口：路由、后台采集、命令行参数、界面启动
│   ├── api/                    # REST API 处理器
│   ├── collector/              # 系统指标采集（/proc、/sys）
│   │   ├── cpu.rs / cpu_power.rs   # CPU 指标与大核自动调度
│   │   ├── battery.rs              # 电池、健康度、充电上限
│   │   ├── hardware.rs             # 手电筒/背光/LED/充电/GPU/扬声器
│   │   ├── mihomo.rs / xtokenhub.rs
│   │   ├── hotkeys.rs / power_key.rs   # 音量键（朝向翻转）、电源键行为
│   │   └── disk.rs / memory.rs / network.rs / process.rs / thermal.rs
│   ├── store/                  # SQLite 持久化
│   ├── alert/                  # 告警引擎
│   ├── nfc/                    # NFC：netlink 控制 / 原始帧收发 / NDEF 编解码 / 常驻服务 / 用户态卡模拟（emulate）
│   └── ws/                     # WebSocket 推送 + PTY 终端
├── device-monitor-web/         # React 前端源码
│   └── src/
│       ├── components/         # 仪表盘卡片组件（含 NfcPanel 页）
│       ├── hooks/              # useWebSocket、useTerminal
│       ├── stores/             # Zustand 状态
│       └── api/                # Axios API 封装
├── static/                     # 前端构建产物（由 Vite 输出，gitignore）
├── scripts/                    # mihomo 订阅脚本与本地覆盖配置
├── .opencode/rules/            # 编码规范（Rust / React / 项目指南）
├── panel/                      # 物理屏 GPU 面板（Slint + femtovg，独立 crate）
├── Cargo.toml
├── build.sh                    # 构建前端+后端并重启服务
├── device-monitor-launcher.sh  # 启动器：API 常驻 + GPU 面板自动重拉（systemd 调用）
├── setup-permissions.sh        # 硬件 sysfs 权限修复
└── test_vibrate.rs             # 振动马达 ioctl 测试工具（rustc 直接编译）
```

运行时生成、不纳入版本管理的文件：`device_monitor.db*`、`static/`、`target/`、`node_modules/`、`battery_effective_max.txt`、`battery_low_streak.txt`、`battery_session_peak.txt`、`refresh_secs.txt`、`rotation.txt`、`panel-suspend.txt`、`panel-theme.txt`、`panel-brightness.txt`、`panel.log`、`api.log`。

---

## 环境要求

### 后端

- **Rust** 1.85+（edition 2024）
- **Linux** 内核，具备 `/proc`、`/sys` 文件系统
- 可选：`ip`、`iw`、`df`、`kill`、`dmesg` 等系统命令

### 前端（开发/构建）

- **Node.js** 18+
- **pnpm** 9+

### 平台说明

部分硬件路径针对**高通 Android/Linux 平台**定制，例如：

- 电池：`/sys/class/power_supply/qcom-battery/`
- 充电器：`/sys/class/power_supply/pmi8998-charger/`
- 背光：`/sys/class/backlight/ae94000.dsi.0/`
- 手电筒：`/sys/class/leds/white:flash`、`yellow:flash`
- 状态 LED：`/sys/class/leds/white:status`

移植到其他设备时需修改 `src/collector/battery.rs`、`src/collector/hardware.rs` 中的 sysfs 路径。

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

# 后端构建
cargo build --release

# 启动（监听 0.0.0.0:3000）
./target/release/device-monitor-server
```

浏览器访问：**http://\<设备IP\>:3000**

### 3. 开发模式

**终端 1 — 后端：**

```bash
cargo run
# 默认监听 http://0.0.0.0:3000
```

**终端 2 — 前端热更新：**

```bash
cd device-monitor-web
pnpm install
pnpm dev
# Vite 开发服务器 http://0.0.0.0:3000
```

> **注意：** `vite.config.ts` 中 API 代理目标为 `localhost:3001`，与后端默认端口 `3000` 不一致。开发时请将代理改为 `http://localhost:3000`，或调整后端端口以匹配。

---

## 物理屏仪表（GPU 面板）

物理屏显示由独立进程 `panel/` 承担（Slint + femtovg，直驱 KMS），经本机 REST + WebSocket 从服务端取数，触摸交互（切页 / 滑动 / 底栏主题）：

设置页（第 4 页）提供的控制：

| 控件 | 行为 |
|------|------|
| 显示方向（横屏 / 竖屏 / 反转） | 落盘 `panel-orientation.txt` / `panel-flip.txt`，面板退出由启动器按新朝向重拉（约 5 秒黑屏过渡） |
| 外观主题（深色 / 浅色） | 立即生效，落盘 `panel-theme.txt`（与底栏主题开关同源） |
| 屏幕亮度滑块 | 下限 2%（防止拖到全黑后触摸找不回），经 `POST /api/hardware/brightness` 写背光节点；滑块拖动期间的密集回调由面板侧工作线程按 50ms 归并后下发，成功后落盘 `panel-brightness.txt`，下次启动补下发 |
| WiFi 管理 | 打开全屏 WiFi 操作页：扫描周边网络（SSID / 加密方式 / 频段 / 信号）、点选网络、自绘键盘输入密码后连接。**只有页面打开时**才调用 `GET /api/network/wifi/scan` 触发一次射频扫描（约 3 秒），关闭页面立即作废在途结果；页面内仅「重新扫描」会再次触发。连接成功后刷新当前连接并只更新列表标记，不再额外扫描 |
| 蓝牙开关 | 「系统 · 网络 · 电源」卡上的蓝牙按钮显示当前状态（已开启 / 已关闭），点击切换。工作线程 `POST /api/network/bluetooth`，期间按钮显示「切换中…」防重复提交；失败时错误显示在卡片脚注。优先 BlueZ `bluetoothctl power`，BlueZ 未接管 hci0 时退回 `hciconfig hci0 down/up` + `rfkill` 软锁 |
| GPS 开关 | 「系统 · 网络 · 电源」卡的 GPS 按钮显示开关与定位状态（搜星中 / 2D 定位 / 3D 定位），点击切换。工作线程 `POST /api/network/gps`，服务端执行 `perseus-gps on\|off`（lhd → glgps → gpsd 整套栈）；关闭时同时 `systemctl disable perseus-gps`，重启后仍保持关闭。状态由 `GET /api/network/gps` 回填（gpsd TPV mode），失败错误显示在卡片脚注 |
| 重启 / 关机 | 点击只打开确认层，确认后 `POST /api/system/power`（`{ "action": "reboot" \| "poweroff" }`）。服务端延迟 1.5 秒再执行 `systemctl --no-block`，让面板先显示「正在重启/关机…」；失败时确认层保留并显示错误，可重试 |

熄屏语义：电源键 / `POST /api/hardware/screen` 只写背光 `bl_power`（4=灭）。熄屏时服务端对触摸屏 `stmfts` 的 evdev 节点做 `EVIOCGRAB` 独占：事件只进服务端 fd 并被丢弃，libinput 收不到，黑屏下的触摸不会再被面板消费（改亮度 / 主题 / 方向）；亮屏释放 grab 即恢复。**不走 input `inhibited`**：那会让驱动 close/open 并反复切 FTS5 scan mode（0x00/0xff），这台机器的触摸 IC 在多次切换后会整块失效（2026-11-01 实测，只能硬复位恢复）。服务端每 2s 巡检 `bl_power`，外部直接改背光状态也会同步。

启动器每次拉起面板前会兜底写一次 `bl_power=0`（`unblank_backlight`）。原因：面板退出（崩溃 / 设置页切换 / 服务重启 / `pkill`）时 DRM 关掉 CRTC，msm 驱动会把 `bl_power` 置 4，而新面板实例只做渲染、从不 unblank 背光 —— 不兜底就会出现「面板进程在跑、画面也在画，但屏幕全黑」，且此时按电源键用的是服务端内存里的旧状态，越按越乱（2026-11-18 定位）。

熄屏后自动 suspend（2026-11-05）：默认**关闭**；`panel-suspend.txt` 写 `1` 才启用。`set_screen_power(false)` 会启动一个 3 秒延迟任务，确认屏幕仍灭且 `device-monitor-panel` 进程存在后执行一次 `systemctl suspend -i`（需要 root 的 polkit 规则；失败只记录、不重试，避免 resume 后立刻再次 suspend 的循环）。这样 DSI PLL/CRTC 也随 suspend 关闭，不再出现“背光灭了但显示链路还在跑”的 0.2W 级浪费。实测 s2idle 可正常唤醒，NetworkManager 在 resume 后自动重连 WiFi；stmfts 驱动的 `stmfts_resume` 会重新启动扫描，唤醒后触摸正常；面板 `screen-watch` 检测到 `bl_power=0` 后恢复 tick/轮询。面板进程缺失时会跳过 suspend，避免“黑屏 + 睡眠”卡死。polkit 规则示例见 `scripts/10-systemd-logind-root-ignore-inhibitors.rules`。

未使用的 CDSP 可在开机后停掉（modem 不能停：停掉后 ath10k 会报 `-108` 且 WiFi 数据面失效；ADSP 负责音频；SLPI 被 `hexagonrpcd-sdsp` 使用）。`scripts/disable-cdsp.service` 会在 `multi-user.target` 后把 `cdsp` remoteproc 置为 `offline`，需要时手动 `echo start > /sys/class/remoteproc/remoteproc1/state` 恢复。

### 触摸屏（FTS5）暖重启后不扫描的修复（2026-11-01）

现象：暖重启（`reboot`，不是整机断电）后触摸完全无响应；`stmfts` 仍有 ~26 次/秒 `STATUS_UPDATE` 中断，raw evdev 0 事件，面板只收到固定坐标的幽灵触点。重启、驱动 unbind/bind、整机冷断电、reset 引脚脉冲都试过，只能偶尔恢复。

根因：主线 FTS5 驱动在 `input_open` 里只下发 `0xa0 0x00 0xff`（scan mode），没有像 FTS4 那样下发 `MS_MT_SENSE_ON (0x93)`。暖重启后芯片的扫描引擎停在关闭状态，scan-mode 命令被 ACK 但不会真正启动扫描；补发 `0x93` 后立即恢复（无需长复位/冷断电）。

修复见 `patches/stmfts5-sense-on-and-vendor-reset.patch`（基于设备内核树里已有 ghost/stuck 补丁的 `stmfts.c`）：

- `stmfts5_input_open` 在 scan mode 之后补发 `STMFTS_MS_MT_SENSE_ON`（0x93）；
- `stmfts_resume` 在系统 suspend 恢复后，如果 input 设备仍处于打开状态（`sdata->running`），重新下发 scan mode `0xff` + `0x93`——否则 `stmfts_power_on` 只做 reset/configure，芯片不会重新扫描，表现为唤醒后屏幕亮但触摸完全无事件；
- `stmfts5_configure` 复位后轮询 `CONTROLLER_READY`（0x03，25ms × 20）——FTS5 固件启动要做 flash CRC，冷启动时单次读会抢跑，轮询到 READY 再继续；
- **`stmfts_power_on` 先拉复位（active-low）再使能 vdd/avdd，保持 500ms 后释放**。触摸的 vdd/avdd 在 DT 里是 `regulator-always-on` 且与显示共用，驱动无法真正切断电源，只能在“上电”阶段用长复位模拟 power-on reset；这是电池耗尽式硬断电后**第一次开机**恢复的关键；
- 接管 DT 的厂商属性 `st,reset-gpio`（标准 `reset-gpios` 不存在），按低电平有效处理；
- 增加 `.shutdown`：暖重启前拉复位并关闭 vdd/avdd，进一步保证下次 probe 是干净状态；
- `reset_hold_ms` / `reset_release_ms` 模块参数默认 500/100，仅用于排障。

**0% 电池 brownout**：2026-11-05 用 `sysrq o` 模拟电池耗尽式硬断电，重新开机后**第一次启动触摸就正常**（新驱动在 reset 保持 500ms + READY 轮询 + 0x93 后恢复），不再需要二次冷断电。极端情况下若仍失效，拔掉充电线、整机断电 60 秒仍是兜底方案。

应用方式：

```bash
cd /home/user/build/linux-sdm845-7.1-rc1-r0
patch -p1 < /path/to/patches/stmfts5-sense-on-and-vendor-reset.patch
make -j8 LLVM=1 ARCH=arm64 KBUILD_MODPOST_WARN=1 M=drivers/input/touchscreen stmfts.ko
zstd -19 -f -o /lib/modules/$(uname -r)/kernel/drivers/input/touchscreen/stmfts.ko.zst \
  drivers/input/touchscreen/stmfts.ko
depmod -a && modprobe -r stmfts && modprobe stmfts
```

验证：暖重启后 raw evdev 滑动 10 秒有 1400+ 字节事件、面板 `[touch-probe]` 正常增长；反复重启/熄屏亮屏不再失效。2026-11-05 电池耗尽后：拔掉充电线、RTC 冷断电约 60 秒再开机，触摸恢复（raw evdev 1560 字节）；随后用 `sysrq o` 模拟硬断电，**第一次开机**触摸即正常，面板 `[touch-probe]` 出现连续真实轨迹。

```bash
# 构建服务端 + 面板（两个 crate 都在 workspace 默认成员里，一条命令编完）
cargo build --release

# 设备上运行（由 device-monitor-launcher.sh 自动拉起，一般不需要手工执行）
SLINT_SCALE_FACTOR=2 SLINT_KMS_ROTATION=90 ./target/release/device-monitor-panel

# macOS 预览（winit 窗口）
cargo run -p device-monitor-panel -- --demo
```

生产环境由 `device-monitor-launcher.sh` 启动：① API 常驻（:3000，面板与 Web 的数据源）；② Slint GPU 面板（唯一显示，异常退出 5 秒自动重拉）。启动前会解绑内核 framebuffer 控制台（fbcon），避免 console 重画盖掉面板画面。启动器可用的环境变量：

| 变量 | 说明 | 默认 |
|------|------|------|
| `SCREEN_ROTATE` | 横屏旋转方向 `90` / `270`（未设置时读 `rotation.txt`） | `90` |
| `SLINT_SCALE_FACTOR` | 面板缩放（2 → 逻辑 1170x540） | `2` |

旧 DRM/KMS 直绘（`--screen`）与 kmscon/ASCII 字符 TUI（`--tui`）已于 2026-09-27 移除，服务进程不再接受任何命令行参数。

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
cargo build --release

# 重启服务
sudo systemctl restart device-monitor
journalctl -u device-monitor -f      # 面板日志见 panel.log，服务日志见 api.log
```

附带的三个 drop-in（`/etc/systemd/system/device-monitor.service.d/`，仓库副本见 `scripts/systemd/`）：

- `wait-for-network.conf` — **不再等任何网络目标**。2026-11-18 之前这里是
  `After=/Wants=network-online.target`，后果是 WiFi 没连上时 `nm-online` 要等满 30 秒才放行，
  这段时间面板根本没启动、屏幕全黑，而且「亮屏时刻」恰好等于「WiFi 连上时刻」，
  看起来就像没 WiFi 就不亮屏。面板只依赖本机 API（`127.0.0.1:3000`）与 sysfs，
  WiFi 卡片每 10 秒轮询、连上后自动回填，不该阻塞显示。连 `network.target` 也一并去掉：
  去掉后服务在 `basic.target`（≈10.7s）就能起。
- `priority.conf` — 开机把面板排到其它设备服务前面（`Before=` 一票 `multi-user.target`
  服务），并给 `Nice=-10 / CPUWeight=10000 / IOWeight=10000`。开机那几秒 CPU/IO 全是
  别的服务在抢，不加权重面板首帧会被拖到 20s+。
- `launcher.conf` — 改用启动器、输出写入 journal（写 tty1 会触发 fbcon 重画，盖掉面板）

### 开机黑屏排查（2026-11-18）

现象：开机后屏幕一直不亮；拔掉 WiFi 后更明显。最后定位到**三条独立原因叠加**，都已修：

1. **服务被网络门槛挡住**（见上面 `wait-for-network.conf`）：WiFi 没连上时服务要等 30s，
   面板进程根本没起。
2. **面板重启后背光没人点亮**：面板退出时 DRM 关 CRTC，msm 驱动把 `bl_power` 置 4；
   新实例只渲染、不 unblank → 「进程在跑、画面在画、屏幕全黑」。启动器现在每次拉起
   面板前兜底写 `bl_power=0`。
3. **后端卡在无超时 TCP connect 上**：`collector::mihomo::get_json()` 用
   `TcpStream::connect` 连 mihomo 控制器，没有超时；开机时 WiFi 还没起来，采集线程在
   `wait_woken` 里卡了 **2 分 22 秒**，期间 API 全部超时、面板不刷新、数据库断更。
   更糟的是服务端启动时按 `bl_power` 决定是否 `EVIOCGRAB` 独占触摸 —— 一旦它卡死，
   触摸也一起失效。修复：
   - `connect_with_timeout()`（900ms 预算）替代裸 `TcpStream::connect`；
   - 采集循环改 `tokio::task::spawn_blocking`，慢采集不再占用 runtime worker；
   - 启动器在**启动 API 之前**就点亮背光，避免服务端启动瞬间误抓触摸。

验证：重启后 `Started Device Monitor` 从 **19.36s → 10.50s**，面板进程从 **20.47s → 11.62s**
（首帧约 12s），屏幕与触摸均正常。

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
| GET | `/api/system/refresh` | 当前界面刷新间隔与可选项（秒） |
| POST | `/api/system/refresh` | 设置刷新间隔，`body: { "secs": 1\|3\|5\|10 }`；立即改变采集心跳（WS 推送、DRM 屏跟随），持久化到 `refresh_secs.txt` |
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
| GET | `/api/battery` | 电池状态（含 `effective_max_pct` / `display_capacity_pct` / `is_degraded` / `at_charge_limit`） |
| GET | `/api/network` | 网络接口列表 |
| GET | `/api/network/wifi` | WiFi 连接信息 |
| GET | `/api/network/wifi/scan` | 主动扫描周边 WiFi（`nmcli dev wifi list --rescan yes`，约 3 秒；仅为面板 WiFi 操作页按需调用）。返回 `ssid` / `bssid` / `signal`（0–100 百分比）/ `security` / `secure` / `frequency_mhz` / `channel` / `band` / `in_use` / `saved`，同 SSID 已去重取最强信号，按信号降序 |
| POST | `/api/network/wifi/connect` | 连接 WiFi，`body: { "ssid": "...", "password": "..." }`；密码留空时优先激活同 SSID 的已保存配置，开放网络可省略密码。最长等待 45 秒（DHCP），失败返回 nmcli 错误文本 |
| GET | `/api/network/bluetooth` | 蓝牙适配器信息 |
| POST | `/api/network/bluetooth` | 开关蓝牙，`body: { "enabled": true }`。优先 BlueZ `bluetoothctl power on/off`；BlueZ 未接管适配器时退回 `hciconfig hci0 up/down` + `rfkill unblock/block bluetooth`（关闭后重启仍保持软锁） |
| GET | `/api/network/gps` | GPS 开关与定位状态：`enabled`（`perseus-gps.service`）、`gpsd`、`mode`（TPV：0 未知 / 1 无定位 / 2 2D / 3 3D）与 `lat` / `lon` / `alt` / `epx` / `epy` / `speed` |
| POST | `/api/network/gps` | 开关 GPS，`body: { "enabled": true }`。执行 `perseus-gps on/off`（lhd → glgps → gpsd）；关闭时同时 `systemctl disable perseus-gps`（重启后保持关闭） |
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
| GET | `/api/alerts/config` | 告警阈值配置 |
| PUT | `/api/alerts/config` | 更新阈值（尚未持久化到磁盘） |

阈值字段与默认值：

| 字段 | 默认值 | 说明 |
|------|--------|------|
| `cpu_temp_threshold` | 70.0 | 最高温度阈值（°C） |
| `memory_threshold` | 90.0 | 内存使用率（%） |
| `disk_threshold` | 90.0 | 磁盘使用率（%，当前未参与判定） |
| `battery_low_threshold` | 15 | 低电量（%，非充电状态） |

另有 XTokenHub 服务离线告警。同类告警冷却时间：**300 秒**。

### 硬件控制

| 方法 | 路径 | 请求体 | 说明 |
|------|------|--------|------|
| GET | `/api/hardware` | — | 当前硬件状态（手电筒、状态 LED、CPU 联动、亮度、屏幕、充电、GPU、WiFi 省电、扬声器） |
| POST | `/api/hardware/flashlight` | `{ "led": "white", "on": true }` | 手电筒 |
| POST | `/api/hardware/brightness` | `{ "percent": 80 }` | 屏幕亮度 0–100 |
| POST | `/api/hardware/screen` | `{ "on": true }` | 屏幕背光开关 |
| POST | `/api/hardware/screen/toggle` | — | 切换屏幕背光 |
| POST | `/api/hardware/vibrate` | `{ "duration_ms": 500 }` | 振动一次 |
| POST | `/api/hardware/vibrate/pattern` | `{ "segments": [{ "duration_ms": 200, "strong_pct": 100, "weak_pct": 0 }], "repeat": false }` | 多段振动模式 |
| POST | `/api/hardware/vibrate/stop` | — | 停止振动 |
| POST | `/api/hardware/status-led` | `{ "on": true, "percent": 50 }`（两项均可选） | 状态 LED |
| POST | `/api/hardware/cpu-status-led-link` | `{ "enabled": true }` | CPU 使用率联动状态 LED 亮度 |
| POST | `/api/hardware/charge-current` | `{ "microamps": 1000000 }` | 充电电流上限（µA） |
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
| POST | `/api/mihomo/subscription/update` | 执行订阅更新脚本（`MIHOMO_FETCH_SUB_SCRIPT`，默认 `/home/user/code/fetch_sub.py`），返回脚本输出与上次更新时间 |

### 数据库管理

| 方法 | 路径 | 说明 |
|------|------|------|
| GET | `/api/database/stats` | 记录数与时间范围 |
| POST | `/api/database/cleanup` | 手动清理 7 天前数据并回收空间（VACUUM + WAL checkpoint） |

### 文件管理

| 方法 | 路径 | 说明 |
|------|------|------|
| GET | `/api/files/list?path=` | 列目录（默认 `/`） |
| GET | `/api/files/stat?path=` | 文件/目录元信息 |
| GET | `/api/files/read?path=&offset=&limit=` | 读取文件（默认 256KB，最大 1MB） |
| PUT | `/api/files/write` | 写文本文件，`body: { "path", "content", "create"? }` |
| POST | `/api/files/upload` | multipart 上传，`path` + `file` 字段 |
| GET | `/api/files/download?path=` | 下载文件（二进制流） |
| POST | `/api/files/mkdir` | 创建目录，`body: { "path" }` |
| POST | `/api/files/rename` | 重命名，`body: { "from", "to" }` |
| POST | `/api/files/move` | 移动，`body: { "from", "to" }` |
| POST | `/api/files/copy` | 复制文件，`body: { "from", "to" }` |
| DELETE | `/api/files/delete?path=&recursive=` | 删除文件或目录 |
| POST | `/api/files/compress` | 压缩，`body: { "paths": [...], "output": "/path/a.zip", "format": "zip\|7z\|rar" }` |
| POST | `/api/files/extract` | 解压，`body: { "path": "/path/a.zip", "dest": "/path/out", "overwrite"? }` |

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

连接后，每当后台完成一次采集（约 5 秒），服务端推送一条 JSON 文本消息，结构与 `SystemOverview` 一致：

```json
{
  "cpu": { "overall_usage": 12.5, "cores": [ ... ], "busy_cores": 0.6, "online_cores": 4 },
  "memory": { "total_mb": 5542, "used_mb": 858, "usage_percent": 15.5, ... },
  "thermal": [ ... ],
  "battery": { "capacity": 85, "status": "Discharging", "power_w": 2.7, "effective_max_pct": 99, "is_degraded": false, ... },
  "network": [ ... ],
  "mihomo": { "available": true, "mode": "rule", "active_proxy": "...", "connection_count": 12, ... },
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

每个连接独立 PTY shell 会话（默认 `$SHELL` 或 `/bin/sh`）。单客户端最多 **3** 个并发会话。

**协议：**

| 方向 | 类型 | 说明 |
|------|------|------|
| 客户端 → 服务端 | Binary | 键盘/粘贴输入（原始字节） |
| 客户端 → 服务端 | Text JSON | `{"type":"resize","cols":80,"rows":24}` |
| 服务端 → 客户端 | Binary | PTY 输出 |
| 服务端 → 客户端 | Text JSON | `{"type":"exit","code":0}` shell 退出时 |

---

## 数据存储

- 数据库文件：`device_monitor.db`（运行目录下，已在 `.gitignore` 排除，WAL 模式）
- **metrics 表**：每次采集的完整 `SystemOverview` JSON 快照（实测约 3.3 KB/行，其中 thermal 的 23 个传感器占约 1.4 KB、network 占约 0.8 KB）
- **落库间隔**默认 **30 秒**（`METRICS_PERSIST_SECS` 可调）：约 2 900 行/天，7 天约 60 MB。改回 5 秒即 1.7 万行/天、7 天约 370 MB —— 库体积由「行大小 × 落库频率」决定，与保留天数无关
- **alerts 表**：告警记录（level、title、message）
- 自动清理：后台任务每小时删除 **7 天**前的 metrics 和 alerts，随后 `VACUUM` 并 `PRAGMA wal_checkpoint(TRUNCATE)` 回收库与 WAL
- 电池健康状态持久化在 `battery_effective_max.txt` / `battery_session_peak.txt` / `battery_low_streak.txt`
- 界面刷新间隔（1/3/5/10 秒，即采集心跳）持久化在 `refresh_secs.txt`，由 `POST /api/system/refresh` 写入

> WAL 模式下 `VACUUM` 会先整库重写进 WAL 再 checkpoint，清理后短时间内 WAL 可达库大小量级；清理任务已自动补一次 `wal_checkpoint(TRUNCATE)`，需要立刻回收空间时直接 `POST /api/database/cleanup`。

---

## 环境变量

| 变量 | 说明 | 默认值 |
|------|------|--------|
| `RUST_LOG` | Rust 日志级别 | `info` |
| `RETENTION_DAYS` | 历史数据保留天数 | `7` |
| `METRICS_PERSIST_SECS` | 指标落库间隔（秒）；实时采集与推送仍为 5 秒 | `30` |
| `MIHOMO_CONTROLLER` | mihomo 控制器地址（外置控制器，非本机也可） | `http://192.168.1.110:9090` |
| `MIHOMO_FETCH_SUB_SCRIPT` | 订阅更新脚本路径 | `/home/user/code/fetch_sub.py` |
| `BATTERY_EFFECTIVE_MAX_PCT` | 强制指定电池实际上限 SOC（跳过学习） | 未设置 |
| `SHELL` | Web 终端默认 shell | `/bin/sh` |
| `LANG` / `LC_ALL` | 服务/面板字符集（中文需 `zh_CN.UTF-8`） | 系统默认 |

启动器另有 `SCREEN_ROTATE`、`SLINT_SCALE_FACTOR`，见「物理屏仪表（GPU 面板）」。

示例：

```bash
RUST_LOG=debug ./target/release/device-monitor-server
```

---

## 命令行参数

服务进程无命令行参数（旧渲染器模式已移除）；物理屏面板为独立二进制，支持 `--demo`（macOS 预览）与 `--page <0-2>`（直达某页）。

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

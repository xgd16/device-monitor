import type { CSSProperties } from 'react';
import {
  RiBatteryChargeLine,
  RiCpuLine,
  RiHardDriveLine,
  RiSpeedLine,
  RiTempHotLine,
  RiWifiLine,
} from '@remixicon/react';
import type { SystemOverview } from '../types';
import {
  batteryStatusLabel,
  batteryDisplayCapacity,
  fmtSpeed,
  percentColor,
  tempColor,
} from './utils';

interface SparklineProps {
  values: number[];
  /** 固定上限；不传则按数据自动缩放 */
  max?: number;
}

function Sparkline({ values, max }: SparklineProps) {
  const points = values.filter((v) => Number.isFinite(v)).slice(-36);
  if (points.length < 2) {
    return (
      <svg className="dm-telemetry__spark" viewBox="0 0 100 24" aria-hidden="true">
        <path d="M2 16 H98" opacity="0.3" />
      </svg>
    );
  }
  const hi = max ?? Math.max(...points, 1e-6);
  const lo = max != null ? 0 : Math.min(...points, 0);
  const span = Math.max(hi - lo, 1e-6);
  const step = 96 / (points.length - 1);
  const d = points
    .map((v, i) => {
      const x = 2 + i * step;
      const y = 22 - ((Math.min(hi, Math.max(lo, v)) - lo) / span) * 20;
      return `${i === 0 ? 'M' : 'L'}${x.toFixed(1)} ${y.toFixed(1)}`;
    })
    .join(' ');
  return (
    <svg
      className="dm-telemetry__spark"
      viewBox="0 0 100 24"
      preserveAspectRatio="none"
      aria-hidden="true"
    >
      <path d={d} />
    </svg>
  );
}

interface TelemetryRailProps {
  data: SystemOverview;
  history: SystemOverview[];
  netSpeed: Record<string, { rx: number; tx: number }>;
}

/**
 * 签名元素「遥测带」：一屏扫过设备 6 项核心实时体征 + 微型趋势。
 * 手机上横向滑动 snap，平板 3 列，桌面 6 列。
 */
export function TelemetryRail({ data, history, netSpeed }: TelemetryRailProps) {
  const thermal = [...data.thermal].sort((a, b) => b.temp_celsius - a.temp_celsius);
  const maxTemp = thermal[0]?.temp_celsius ?? 0;
  const cores = Math.max(data.cpu.cores.length, 1);
  const load1 = data.load_avg[0] ?? 0;
  const loadPct = (load1 / cores) * 100;

  const totalRx = Object.values(netSpeed).reduce((s, n) => s + n.rx, 0);
  const totalTx = Object.values(netSpeed).reduce((s, n) => s + n.tx, 0);

  const battery = data.battery;
  const batteryPct = batteryDisplayCapacity(battery);
  const charging =
    battery.status === 'Charging' ||
    battery.status === 'Supplement' ||
    (battery.charge_source === 'wireless' && battery.status !== 'Full');
  const batteryColor =
    battery.status === 'Supplement'
      ? 'warning'
      : charging
        ? 'accent'
        : batteryPct < 20
          ? 'danger'
          : 'success';
  const batteryNote =
    batteryPct >= 100 || battery.status === 'Full'
      ? '已充满'
      : charging
        ? '充电中'
        : batteryStatusLabel(battery.status, battery);

  /** 由历史网络累计字节推导最近 36 个采样的实时下载速率（B/s） */
  const rxHistory: number[] = [];
  const recent = history.slice(-37);
  for (let i = 1; i < recent.length; i += 1) {
    const prev = recent[i - 1];
    const cur = recent[i];
    const dt = cur.timestamp - prev.timestamp;
    if (dt <= 0) continue;
    let bytes = 0;
    for (const iface of cur.network) {
      const before = prev.network.find((n) => n.name === iface.name);
      if (before) bytes += Math.max(0, iface.rx_bytes - before.rx_bytes);
    }
    rxHistory.push(bytes / dt);
  }

  const cells = [
    {
      key: 'cpu',
      label: 'CPU',
      icon: RiCpuLine,
      color: percentColor(data.cpu.overall_usage),
      value: data.cpu.overall_usage.toFixed(0),
      unit: '%',
      note: `${cores} 核`,
      spark: history.map((h) => h.cpu.overall_usage),
      max: 100,
      aria: `CPU 使用率 ${data.cpu.overall_usage.toFixed(0)}%`,
    },
    {
      key: 'mem',
      label: '内存',
      icon: RiHardDriveLine,
      color: percentColor(data.memory.usage_percent),
      value: data.memory.usage_percent.toFixed(0),
      unit: '%',
      note: `${(data.memory.used_mb / 1024).toFixed(1)} GB`,
      spark: history.map((h) => h.memory.usage_percent),
      max: 100,
      aria: `内存占用 ${data.memory.usage_percent.toFixed(0)}%`,
    },
    {
      key: 'temp',
      label: '最高温',
      icon: RiTempHotLine,
      color: tempColor(maxTemp),
      value: maxTemp.toFixed(1),
      unit: '°C',
      note: thermal[0]?.name.replace(/-thermal$/i, '') ?? '—',
      spark: history.map((h) => Math.max(0, ...h.thermal.map((t) => t.temp_celsius))),
      max: 100,
      aria: `最高温度 ${maxTemp.toFixed(1)} 摄氏度`,
    },
    {
      key: 'battery',
      label: '电池',
      icon: RiBatteryChargeLine,
      color: batteryColor,
      value: String(battery.capacity),
      unit: '%',
      note: batteryNote,
      spark: history.map((h) => h.battery.capacity),
      max: 100,
      aria: `电池电量 ${battery.capacity}%，${batteryNote}`,
    },
    {
      key: 'net',
      label: '网络',
      icon: RiWifiLine,
      color: 'accent',
      value: `↓ ${fmtSpeed(totalRx)}`,
      unit: '',
      note: `↑ ${fmtSpeed(totalTx)}`,
      spark: rxHistory,
      aria: `网络下载 ${fmtSpeed(totalRx)}，上传 ${fmtSpeed(totalTx)}`,
    },
    {
      key: 'load',
      label: '负载',
      icon: RiSpeedLine,
      color: percentColor(loadPct),
      value: load1.toFixed(2),
      unit: '',
      note: `${data.process_count} 进程`,
      spark: history.map((h) => h.load_avg[0] ?? 0),
      max: Math.max(cores * 2, 1),
      aria: `1 分钟负载 ${load1.toFixed(2)}，共 ${data.process_count} 个进程`,
    },
  ] as const;

  return (
    <div className="dm-telemetry" role="group" aria-label="实时遥测">
      {cells.map((cell, i) => {
        const Icon = cell.icon;
        return (
          <div
            key={cell.key}
            className="dm-telemetry__cell"
            style={{ '--dm-i': i, '--cell-color': `var(--${cell.color})` } as CSSProperties}
            role="group"
            aria-label={cell.aria}
          >
            <div className="dm-telemetry__top">
              <span>{cell.label}</span>
              <Icon aria-hidden="true" />
            </div>
            <div className="dm-telemetry__value">
              <span className={cell.value.length > 8 ? 'text-[1.02rem]' : undefined}>
                {cell.value}
              </span>
              {cell.unit && <small>{cell.unit}</small>}
            </div>
            <Sparkline values={cell.spark} max={'max' in cell ? cell.max : undefined} />
            <div className="flex items-center justify-between gap-2 font-mono text-[10px] text-muted">
              <span className="truncate">{cell.note}</span>
            </div>
          </div>
        );
      })}
    </div>
  );
}

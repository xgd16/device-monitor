import { useEffect, useState, useMemo, useRef } from 'react';
import {
  RiBarChartBoxLine,
  RiCpuLine,
  RiDashboardLine,
  RiHardDriveLine,
  RiSettings3Line,
  RiWifiLine,
} from '@remixicon/react';
import { useDeviceStore } from './stores/useDeviceStore';
import { useWebSocket } from './hooks/useWebSocket';
import {
  fetchProcesses,
  fetchWifi,
  fetchBluetooth,
  fetchAlerts,
  fetchRefresh,
  setRefresh,
} from './api';
import type { ProcessInfo, WifiInfo, BluetoothInfo, AlertItem } from './types';
import { AppShell, BrandGlyph, type AppPage } from './components/AppShell';
import { TelemetryRail } from './components/TelemetryRail';
import { CpuCard } from './components/CpuCard';
import { MemoryCard } from './components/MemoryCard';
import { MetricsBar } from './components/MetricsBar';
import { CoreBars } from './components/CoreBars';
import { ThermalCard } from './components/ThermalCard';
import { NetworkCard } from './components/NetworkCard';
import { WirelessCard } from './components/WirelessCard';
import { ProcessManager } from './components/ProcessManager';
import { AlertsCard } from './components/AlertsCard';
import { BatteryCard } from './components/BatteryCard';
import { DiskCard } from './components/DiskCard';
import { HardwareControl } from './components/HardwareControl';
import { GpuMonitorCard } from './components/GpuMonitorCard';
import { SystemStatusCard } from './components/SystemStatusCard';
import { ReportsPanel } from './components/ReportsPanel';
import { TerminalPanel } from './components/TerminalPanel';
import { FileManager } from './components/FileManager';
import { NfcPanel } from './components/NfcPanel';

type MonitorSection = 'overview' | 'cpu' | 'network' | 'hardware' | 'system' | 'reports';

const MONITOR_SECTIONS: {
  id: MonitorSection;
  label: string;
  icon: typeof RiDashboardLine;
}[] = [
  { id: 'overview', label: '总览', icon: RiDashboardLine },
  { id: 'cpu', label: '处理器', icon: RiCpuLine },
  { id: 'network', label: '网络', icon: RiWifiLine },
  { id: 'hardware', label: '硬件', icon: RiSettings3Line },
  { id: 'system', label: '系统', icon: RiHardDriveLine },
  { id: 'reports', label: '报表', icon: RiBarChartBoxLine },
];

const VALID_SECTIONS = new Set<string>(MONITOR_SECTIONS.map((s) => s.id));

export function App() {
  const data = useDeviceStore((s) => s.data);
  const history = useDeviceStore((s) => s.history);
  const netSpeed = useDeviceStore((s) => s.netSpeed);
  const connected = useDeviceStore((s) => s.connected);
  useWebSocket();

  const [page, setPage] = useState<AppPage>(() => {
    const saved = localStorage.getItem('dm-page');
    if (saved === 'monitor' || saved === 'terminal' || saved === 'files' || saved === 'nfc') {
      return saved;
    }
    return 'monitor';
  });

  const [monitorSection, setMonitorSection] = useState<MonitorSection>(() => {
    const saved = localStorage.getItem('dm-monitor-section');
    return saved && VALID_SECTIONS.has(saved) ? (saved as MonitorSection) : 'overview';
  });
  const monitorScrollRef = useRef<HTMLDivElement>(null);

  const changeMonitorSection = (next: MonitorSection) => {
    setMonitorSection(next);
    monitorScrollRef.current?.scrollTo({ top: 0 });
  };
  useEffect(() => {
    localStorage.setItem('dm-monitor-section', monitorSection);
  }, [monitorSection]);

  // 终端首次进入后保持挂载：切到别的页面不销毁 PTY 会话，回来还能接着用
  const [terminalMounted, setTerminalMounted] = useState(page === 'terminal');
  const changePage = (next: AppPage) => {
    if (next === 'terminal') setTerminalMounted(true);
    setPage(next);
  };

  const [theme, setTheme] = useState<'dark' | 'light'>(() => {
    const saved = localStorage.getItem('dm-theme');
    if (saved === 'light' || saved === 'dark') return saved;
    return window.matchMedia('(prefers-color-scheme: light)').matches ? 'light' : 'dark';
  });

  // 界面刷新间隔（秒）：先显示本地缓存的值避免闪烁，再以服务端为准
  const [refreshSecs, setRefreshSecs] = useState<number>(() => {
    const saved = Number(localStorage.getItem('dm-refresh'));
    return [1, 3, 5, 10].includes(saved) ? saved : 5;
  });

  useEffect(() => {
    fetchRefresh()
      .then((c) => setRefreshSecs(c.refresh_secs))
      .catch(() => {});
  }, []);

  const changeRefresh = (secs: number) => {
    setRefreshSecs(secs);
    localStorage.setItem('dm-refresh', String(secs));
    setRefresh(secs).catch(() => {
      // 失败时回滚为服务端实际值
      fetchRefresh()
        .then((c) => setRefreshSecs(c.refresh_secs))
        .catch(() => {});
    });
  };

  useEffect(() => {
    document.documentElement.setAttribute('data-theme', theme);
    localStorage.setItem('dm-theme', theme);
    const meta = document.querySelector('meta[name="theme-color"]');
    if (meta) meta.setAttribute('content', theme === 'dark' ? '#0f1218' : '#f3f6f8');
  }, [theme]);

  useEffect(() => {
    localStorage.setItem('dm-page', page);
  }, [page]);

  const [processes, setProcesses] = useState<ProcessInfo[]>([]);
  const [wifi, setWifi] = useState<WifiInfo | null>(null);
  const [bluetooth, setBluetooth] = useState<BluetoothInfo | null>(null);
  const [alerts, setAlerts] = useState<AlertItem[]>([]);

  useEffect(() => {
    const load = () => {
      fetchProcesses()
        .then(setProcesses)
        .catch(() => {});
      fetchWifi()
        .then(setWifi)
        .catch(() => {});
      fetchBluetooth()
        .then(setBluetooth)
        .catch(() => {});
      fetchAlerts()
        .then(setAlerts)
        .catch(() => {});
    };
    load();
    const t = setInterval(load, 10000);
    return () => clearInterval(t);
  }, []);

  const cpuHistory = useMemo(() => history.map((h) => h.cpu.overall_usage), [history]);
  const memHistory = useMemo(() => history.map((h) => h.memory.usage_percent), [history]);
  const historyTimestamps = useMemo(() => history.map((h) => h.timestamp), [history]);

  const reloadProcesses = () =>
    fetchProcesses()
      .then(setProcesses)
      .catch(() => {});

  return (
    <AppShell
      connected={connected}
      uptime={data?.uptime ?? 0}
      theme={theme}
      page={page}
      onThemeChange={setTheme}
      onPageChange={changePage}
      refreshSecs={refreshSecs}
      onRefreshChange={changeRefresh}
    >
      {/* 监控：数据未到时的启动等待画面 */}
      {page === 'monitor' && !data && (
        <div className="dm-page-scroll">
          <div className="dm-boot">
            <span className="dm-boot__ring">
              <BrandGlyph size={30} />
            </span>
            <p>{connected ? '已连接，等待数据…' : '正在连接设备…'}</p>
          </div>
        </div>
      )}

      {page === 'monitor' && data && (
        <div className="dm-monitor" ref={monitorScrollRef}>
          <div className="dm-subnav" role="tablist" aria-label="监控分区">
            {MONITOR_SECTIONS.map((s) => {
              const Icon = s.icon;
              const active = monitorSection === s.id;
              return (
                <button
                  key={s.id}
                  type="button"
                  role="tab"
                  aria-selected={active}
                  className="dm-subnav__btn"
                  onClick={() => changeMonitorSection(s.id)}
                >
                  <Icon aria-hidden="true" />
                  {s.label}
                </button>
              );
            })}
          </div>

          <div className="dm-monitor__body">
            {monitorSection === 'overview' && (
              <div key="overview" className="dm-page-in" role="tabpanel" aria-label="总览">
                <TelemetryRail data={data} history={history} netSpeed={netSpeed} />
                <div className="grid grid-cols-1 gap-2.5 md:grid-cols-2 md:gap-3 xl:grid-cols-6 xl:gap-4">
                  <CpuCard
                    cpu={data.cpu}
                    history={cpuHistory}
                    timestamps={historyTimestamps}
                    loadAvg={data.load_avg}
                    className="xl:col-span-3"
                  />
                  <MemoryCard
                    memory={data.memory}
                    history={memHistory}
                    timestamps={historyTimestamps}
                    className="xl:col-span-3"
                  />
                  <BatteryCard battery={data.battery} className="xl:col-span-2" />
                  <MetricsBar data={data} processes={processes} />
                  <AlertsCard alerts={alerts} className="md:col-span-2 xl:col-span-4" />
                </div>
              </div>
            )}

            {monitorSection === 'cpu' && (
              <div
                key="cpu"
                className="dm-page-in grid grid-cols-1 gap-2.5 md:grid-cols-2 md:gap-3 xl:gap-4"
                role="tabpanel"
                aria-label="处理器"
              >
                <CoreBars
                  cores={data.cpu.cores}
                  overallUsage={data.cpu.overall_usage}
                  loadAvg={data.load_avg}
                  thermal={data.thermal}
                />
                <ThermalCard thermal={data.thermal} />
              </div>
            )}

            {monitorSection === 'network' && (
              <div
                key="network"
                className="dm-page-in grid grid-cols-1 gap-2.5 md:grid-cols-2 md:gap-3 xl:gap-4"
                role="tabpanel"
                aria-label="网络"
              >
                <NetworkCard network={data.network} netSpeed={netSpeed} />
                <WirelessCard wifi={wifi} bluetooth={bluetooth} />
              </div>
            )}

            {monitorSection === 'hardware' && (
              <div key="hardware" className="dm-page-in" role="tabpanel" aria-label="硬件控制">
                <HardwareControl />
              </div>
            )}

            {monitorSection === 'system' && (
              <div
                key="system"
                className="dm-page-in grid grid-cols-1 gap-2.5 md:grid-cols-2 md:gap-3 xl:grid-cols-3 xl:gap-4"
                role="tabpanel"
                aria-label="系统"
              >
                <DiskCard />
                <GpuMonitorCard />
                <SystemStatusCard data={data} processes={processes} netSpeed={netSpeed} />
                <ProcessManager
                  processes={processes}
                  onRefresh={reloadProcesses}
                  className="md:col-span-2 xl:col-span-3"
                />
              </div>
            )}

            {monitorSection === 'reports' && (
              <div key="reports" className="dm-page-in" role="tabpanel" aria-label="历史报表">
                <ReportsPanel />
              </div>
            )}
          </div>
        </div>
      )}

      {terminalMounted && (
        <div className="dm-workspace" style={{ display: page === 'terminal' ? 'flex' : 'none' }}>
          <TerminalPanel fullPage />
        </div>
      )}

      {/* 文件页常驻挂载：切换页面时保留已打开标签、滚动位置和未保存编辑 */}
      <div className="dm-workspace" style={{ display: page === 'files' ? 'flex' : 'none' }}>
        <FileManager fullPage active={page === 'files'} />
      </div>

      {page === 'nfc' && (
        <div className="dm-page-scroll">
          <NfcPanel />
        </div>
      )}
    </AppShell>
  );
}

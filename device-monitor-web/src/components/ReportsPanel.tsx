import { useCallback, useEffect, useState } from 'react';
import { Spinner, Button } from '@heroui/react';
import { fetchHistoryMetrics, fetchDatabaseStats } from '../api';
import type { HistorySeries, DatabaseStats } from '../types';
import { HistoryChart } from './HistoryChart';
import { chartPalette, useChartTheme } from './chartTheme';
import { Panel } from './Panel';

const RANGES = [
  { key: '1h', label: '1 小时' },
  { key: '6h', label: '6 小时' },
  { key: '24h', label: '24 小时' },
  { key: '7d', label: '7 天' },
] as const;

type RangeKey = (typeof RANGES)[number]['key'];

function fmtRangeTime(ts: number) {
  return new Date(ts * 1000).toLocaleString('zh-CN', { hour12: false });
}

export function ReportsPanel() {
  const [range, setRange] = useState<RangeKey>('24h');
  const [series, setSeries] = useState<HistorySeries | null>(null);
  const [stats, setStats] = useState<DatabaseStats | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState('');
  const theme = useChartTheme();
  const pal = chartPalette(theme);

  const fetchData = useCallback(async () => {
    return Promise.all([fetchHistoryMetrics(range), fetchDatabaseStats().catch(() => null)]);
  }, [range]);

  const reload = useCallback(async () => {
    setLoading(true);
    setError('');
    try {
      const [hist, dbStats] = await fetchData();
      setSeries(hist);
      setStats(dbStats);
    } catch {
      setError('加载历史数据失败');
      setSeries(null);
    } finally {
      setLoading(false);
    }
  }, [fetchData]);

  useEffect(() => {
    let cancelled = false;
    fetchData()
      .then(([hist, dbStats]) => {
        if (cancelled) return;
        setSeries(hist);
        setStats(dbStats);
        setError('');
      })
      .catch(() => {
        if (cancelled) return;
        setError('加载历史数据失败');
        setSeries(null);
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [fetchData]);

  const ts = series?.timestamps ?? [];

  return (
    <div className="flex flex-col gap-3">
      {/* 工具栏 */}
      <Panel
        label="历史报表"
        index={23}
        hint={<span>{RANGES.find((r) => r.key === range)?.label}</span>}
        bodyClassName="gap-3"
      >
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="dm-seg" role="group" aria-label="时间范围">
            {RANGES.map((r) => (
              <button
                key={r.key}
                type="button"
                className="dm-seg__btn"
                aria-pressed={range === r.key}
                onClick={() => {
                  setLoading(true);
                  setRange(r.key);
                }}
              >
                {r.label}
              </button>
            ))}
          </div>
          <Button size="sm" variant="secondary" onPress={reload} className="font-mono text-xs">
            刷新
          </Button>
        </div>
        {series && series.count > 0 ? (
          <div className="flex flex-wrap items-center gap-x-2 gap-y-0.5 font-mono text-[11px] text-muted">
            <span>
              {fmtRangeTime(series.from)} — {fmtRangeTime(series.to)}
            </span>
            <span aria-hidden>·</span>
            <span>{series.count} 个采样点</span>
            {stats && (
              <>
                <span aria-hidden>·</span>
                <span>库内共 {stats.metrics_count} 条</span>
              </>
            )}
          </div>
        ) : (
          <span className="font-mono text-[11px] text-muted">暂无采样数据</span>
        )}
      </Panel>

      {loading && (
        <div className="flex items-center justify-center gap-3 py-16 text-sm text-muted">
          <Spinner size="lg" />
          正在加载历史采样…
        </div>
      )}

      {!loading && error && (
        <Panel label="历史报表" index={23}>
          <p className="py-6 text-center text-sm text-muted">{error}</p>
        </Panel>
      )}

      {!loading && !error && series && series.count < 2 && (
        <Panel label="历史报表" index={23} bodyClassName="gap-2">
          <p className="py-4 text-center text-sm text-muted">该时间范围内暂无足够历史数据</p>
          <p className="text-center font-mono text-[11px] opacity-70">
            服务每 5 秒采集一次，数据保留 7 天。请稍后再试或缩短时间范围。
          </p>
        </Panel>
      )}

      {!loading && !error && series && series.count >= 2 && (
        <div className="grid grid-cols-1 gap-2.5 md:grid-cols-2 md:gap-3 xl:gap-4">
          <Panel label="CPU 使用率" index={24} bodyClassName="gap-2">
            <HistoryChart
              timestamps={ts}
              range={range}
              series={[
                { name: 'CPU %', data: series.cpu_usage, color: pal.accent, unit: '%', area: true },
              ]}
            />
          </Panel>

          <Panel label="内存" index={24} bodyClassName="gap-2">
            <HistoryChart
              timestamps={ts}
              range={range}
              series={[
                { name: '使用率 %', data: series.memory_percent, color: pal.success, area: true },
                { name: '已用 MB', data: series.memory_used_mb, color: pal.success, yAxisIndex: 1 },
              ]}
            />
          </Panel>

          <Panel label="系统负载" index={24} bodyClassName="gap-2">
            <HistoryChart
              timestamps={ts}
              range={range}
              series={[
                { name: '1 min', data: series.load_1, color: pal.accent },
                { name: '5 min', data: series.load_5, color: pal.violet },
                { name: '15 min', data: series.load_15, color: pal.violet },
              ]}
            />
          </Panel>

          <Panel label="电池" index={24} bodyClassName="gap-2">
            <HistoryChart
              timestamps={ts}
              range={range}
              series={[
                { name: '电量 %', data: series.battery_capacity, color: pal.warning, area: true },
                { name: '功率 W', data: series.battery_power_w, color: pal.warning, yAxisIndex: 1 },
              ]}
            />
          </Panel>

          <Panel label="最高温度" index={24} bodyClassName="gap-2">
            <HistoryChart
              timestamps={ts}
              range={range}
              series={[{ name: '°C', data: series.thermal_max, color: pal.danger, area: true }]}
            />
          </Panel>

          <Panel label="网络流量" index={24} bodyClassName="gap-2">
            <HistoryChart
              timestamps={ts}
              range={range}
              series={[
                { name: '下载 KB/s', data: series.network_rx_kbps, color: pal.accent, area: true },
                { name: '上传 KB/s', data: series.network_tx_kbps, color: pal.warning, area: true },
              ]}
            />
          </Panel>

          <Panel label="进程数" index={24} className="h-full md:col-span-2" bodyClassName="gap-2">
            <HistoryChart
              timestamps={ts}
              range={range}
              height={180}
              series={[
                { name: '进程数', data: series.process_count, color: pal.neutral, area: true },
              ]}
            />
          </Panel>
        </div>
      )}
    </div>
  );
}

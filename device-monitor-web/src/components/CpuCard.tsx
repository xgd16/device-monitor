import { useEffect, useState } from 'react';
import { Spinner } from '@heroui/react';
import { TrendMetricCard } from './TrendMetricCard';
import type { CpuInfo, CpuGovernor } from '../types';
import {
  errorMessage,
  fetchCpuGovernor,
  setCpuGovernor,
  setCpuLowPowerMode,
  setCpuNormalMode,
} from '../api';

interface CpuCardProps {
  cpu: CpuInfo;
  history: number[];
  timestamps?: number[];
  loadAvg: number[];
  className?: string;
}

const governorDescriptions: Record<string, string> = {
  performance: '最高性能',
  powersave: '省电',
  schedutil: '智能调度',
  ondemand: '按需调频',
  conservative: '保守调频',
  userspace: '用户控制',
};

export function CpuCard({ cpu, history, timestamps, loadAvg, className }: CpuCardProps) {
  const [governor, setGovernor] = useState<CpuGovernor | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [mode, setMode] = useState<'normal' | 'low-power'>('normal');

  useEffect(() => {
    let cancelled = false;
    fetchCpuGovernor()
      .then((data) => {
        if (cancelled) return;
        setGovernor(data);
        setMode(data.current === 'userspace' ? 'low-power' : 'normal');
      })
      .catch((err) => {
        console.error('Failed to fetch governor:', err);
      });
    return () => {
      cancelled = true;
    };
  }, []);

  const handleGovernorChange = async (newGovernor: string) => {
    if (!newGovernor || newGovernor === governor?.current) return;

    setLoading(true);
    setError(null);

    try {
      const data = await setCpuGovernor(newGovernor);
      setGovernor(data.governor);
      setMode(newGovernor === 'userspace' ? 'low-power' : 'normal');
    } catch (e) {
      setError(errorMessage(e, '设置失败'));
      setTimeout(() => setError(null), 3000);
    } finally {
      setLoading(false);
    }
  };

  const handleLowPowerMode = async () => {
    setLoading(true);
    setError(null);

    try {
      const data = await setCpuLowPowerMode();
      setGovernor(data.governor);
      setMode('low-power');
    } catch (e) {
      setError(errorMessage(e, '设置失败'));
      setTimeout(() => setError(null), 3000);
    } finally {
      setLoading(false);
    }
  };

  const handleNormalMode = async () => {
    setLoading(true);
    setError(null);

    try {
      const data = await setCpuNormalMode();
      setGovernor(data.governor);
      setMode('normal');
    } catch (e) {
      setError(errorMessage(e, '设置失败'));
      setTimeout(() => setError(null), 3000);
    } finally {
      setLoading(false);
    }
  };

  const segBtn =
    'min-h-6 px-2 py-0.5 transition-colors disabled:opacity-60 disabled:cursor-default md:min-h-7 md:px-2.5 md:py-1';

  const headerExtra = (
    <>
      {loading && <Spinner size="sm" />}
      <div className="inline-flex shrink-0 overflow-hidden rounded-lg border border-default-200 font-mono text-[11px]">
        <button
          type="button"
          onClick={handleLowPowerMode}
          disabled={loading || mode === 'low-power'}
          className={`${segBtn} ${
            mode === 'low-power' ? 'bg-warning text-warning-foreground' : 'hover:bg-content2'
          }`}
        >
          省电
        </button>
        <button
          type="button"
          onClick={handleNormalMode}
          disabled={loading || mode === 'normal'}
          className={`${segBtn} border-l border-default-200 ${
            mode === 'normal' ? 'bg-success text-success-foreground' : 'hover:bg-content2'
          }`}
        >
          正常
        </button>
      </div>
      {governor && (
        <select
          value={governor.current}
          onChange={(e) => handleGovernorChange(e.target.value)}
          disabled={loading}
          aria-label="CPU 调速器"
          className="max-w-28 truncate rounded-md border border-default-200 bg-content2 px-1.5 py-0.5 font-mono text-[10.5px] transition-colors hover:border-default-300 focus:ring-1 focus:ring-primary focus:outline-none disabled:opacity-50 sm:max-w-44 sm:px-2 sm:py-1 sm:text-[11px]"
        >
          {governor.available.map((gov) => (
            <option key={gov} value={gov}>
              {gov}
              {governorDescriptions[gov] ? ` · ${governorDescriptions[gov]}` : ''}
            </option>
          ))}
        </select>
      )}
    </>
  );

  return (
    <TrendMetricCard
      title="处理器"
      value={cpu.overall_usage}
      variant="cpu"
      history={history}
      timestamps={timestamps}
      headerExtra={headerExtra}
      index={0}
      className={className}
      banner={
        error ? (
          <div className="rounded-md border border-danger/30 bg-danger-50 px-2 py-1 text-[10px] text-danger">
            {error}
          </div>
        ) : undefined
      }
      footer={
        <>
          <span>负载 {loadAvg.map((v) => v.toFixed(2)).join(' / ')}</span>
          <span>·</span>
          <span>{cpu.cores[0]?.frequency_mhz || 0} MHz</span>
          <span>·</span>
          <span>{cpu.cores.length} 核</span>
        </>
      }
    />
  );
}

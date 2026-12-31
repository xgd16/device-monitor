import { useMemo, useState, useCallback, useEffect, useRef } from 'react';
import { Chip, Button } from '@heroui/react';
import { RiCloseLine, RiSearchLine } from '@remixicon/react';
import { Panel } from './Panel';
import { statusLabel, statusColor, fmtMem } from './utils';
import { killProcess, errorMessage } from '../api';
import type { ProcessInfo } from '../types';

interface ProcessManagerProps {
  processes: ProcessInfo[];
  onRefresh?: () => void;
  /** 侧栏紧凑模式：固定行数、无分页 */
  compact?: boolean;
  className?: string;
}

type SortKey = 'pid' | 'name' | 'status' | 'cpu_usage' | 'memory_mb' | 'threads' | 'ppid';
type SortDir = 'asc' | 'desc';

const SIGNALS = [
  { key: 'TERM', label: '终止 (SIGTERM)', variant: 'secondary' as const },
  { key: 'KILL', label: '强杀 (SIGKILL)', variant: 'danger' as const },
  { key: 'STOP', label: '暂停 (SIGSTOP)', variant: 'outline' as const },
  { key: 'CONT', label: '继续 (SIGCONT)', variant: 'secondary' as const },
];

const PAGE_SIZE = 30;
const COMPACT_ROWS = 10;

interface SortIconProps {
  col: SortKey;
  sortKey: SortKey;
  sortDir: SortDir;
}

function SortIcon({ col, sortKey, sortDir }: SortIconProps) {
  if (sortKey !== col) return <span className="ml-0.5 opacity-35">↕</span>;
  return <span className="ml-0.5 opacity-80">{sortDir === 'asc' ? '↑' : '↓'}</span>;
}

interface ThSortProps extends SortIconProps {
  label: string;
  align?: 'text-right' | 'text-left';
  className?: string;
  onSort: (key: SortKey) => void;
}

function ThSort({
  col,
  label,
  align = 'text-right',
  className = '',
  sortKey,
  sortDir,
  onSort,
}: ThSortProps) {
  const active = sortKey === col;
  return (
    <th
      scope="col"
      aria-sort={active ? (sortDir === 'asc' ? 'ascending' : 'descending') : 'none'}
      className={`${align} px-2 py-2 font-mono text-[10.5px] font-medium whitespace-nowrap select-none sm:text-[11px] ${className}`}
    >
      <button
        type="button"
        onClick={() => onSort(col)}
        className={`inline-flex min-h-7 items-center gap-0.5 rounded px-0.5 transition-colors hover:text-foreground ${
          active ? 'text-foreground' : 'text-muted'
        }`}
      >
        {label}
        <SortIcon col={col} sortKey={sortKey} sortDir={sortDir} />
      </button>
    </th>
  );
}

export function ProcessManager({
  processes,
  onRefresh,
  compact = false,
  className,
}: ProcessManagerProps) {
  const [search, setSearch] = useState('');
  const [sortKey, setSortKey] = useState<SortKey>('cpu_usage');
  const [sortDir, setSortDir] = useState<SortDir>('desc');
  const [actionPid, setActionPid] = useState<number | null>(null);
  const [actionLoading, setActionLoading] = useState(false);
  const [actionMsg, setActionMsg] = useState<{ type: 'ok' | 'err'; text: string } | null>(null);
  const [page, setPage] = useState(1);
  const closeTimer = useRef<number | null>(null);

  const closeSheet = useCallback(() => {
    if (closeTimer.current != null) {
      window.clearTimeout(closeTimer.current);
      closeTimer.current = null;
    }
    setActionPid(null);
    setActionMsg(null);
  }, []);

  useEffect(() => {
    if (actionPid == null) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && !actionLoading) closeSheet();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [actionPid, actionLoading, closeSheet]);

  useEffect(
    () => () => {
      if (closeTimer.current != null) window.clearTimeout(closeTimer.current);
    },
    [],
  );

  const toggleSort = (key: SortKey) => {
    if (sortKey === key) {
      setSortDir((d) => (d === 'asc' ? 'desc' : 'asc'));
    } else {
      setSortKey(key);
      setSortDir(key === 'name' || key === 'status' ? 'asc' : 'desc');
    }
    setPage(1);
  };

  const filtered = useMemo(() => {
    let list = processes;
    if (search.trim()) {
      const q = search.trim().toLowerCase();
      list = list.filter(
        (p) =>
          p.name.toLowerCase().includes(q) ||
          String(p.pid).includes(q) ||
          String(p.ppid).includes(q),
      );
    }
    return [...list].sort((a, b) => {
      const va = a[sortKey];
      const vb = b[sortKey];
      let cmp: number;
      if (typeof va === 'string' && typeof vb === 'string') {
        cmp = va.toLowerCase().localeCompare(vb.toLowerCase());
      } else {
        cmp = Number(va) - Number(vb);
      }
      return sortDir === 'asc' ? cmp : -cmp;
    });
  }, [processes, search, sortKey, sortDir]);

  // 搜索/排序变化时重置页码
  const totalPages = Math.max(1, Math.ceil(filtered.length / PAGE_SIZE));
  const safePage = Math.min(page, totalPages);
  const paged = compact
    ? filtered.slice(0, COMPACT_ROWS)
    : filtered.slice((safePage - 1) * PAGE_SIZE, safePage * PAGE_SIZE);

  const stats = useMemo(() => {
    const totalMem = processes.reduce((s, p) => s + p.memory_mb, 0);
    const totalCpu = processes.reduce((s, p) => s + p.cpu_usage, 0);
    const running = processes.filter((p) => p.status.includes('run')).length;
    return { totalMem, totalCpu, running, total: processes.length };
  }, [processes]);

  const actionTarget = useMemo(
    () => (actionPid == null ? null : (processes.find((p) => p.pid === actionPid) ?? null)),
    [actionPid, processes],
  );

  const handleSignal = useCallback(
    async (pid: number, signal: string) => {
      setActionLoading(true);
      setActionMsg(null);
      try {
        const res = await killProcess(pid, signal);
        if (res.code === 0) {
          setActionMsg({ type: 'ok', text: `已发送 ${signal} 到 PID ${pid}` });
          closeTimer.current = window.setTimeout(() => {
            closeTimer.current = null;
            onRefresh?.();
            setActionPid(null);
            setActionMsg(null);
          }, 900);
        } else {
          setActionMsg({ type: 'err', text: res.error || '操作失败' });
        }
      } catch (e) {
        setActionMsg({ type: 'err', text: errorMessage(e, '请求失败') });
      } finally {
        setActionLoading(false);
      }
    },
    [onRefresh],
  );

  return (
    <>
      <Panel
        label={compact ? '进程 Top' : '进程管理'}
        index={22}
        className={className}
        hint={
          <>
            <span>{stats.total} 进程</span>
            <span aria-hidden>·</span>
            <span className="text-success">{stats.running} 运行</span>
            {!compact && (
              <>
                <span className="hidden sm:inline" aria-hidden>
                  ·
                </span>
                <span className="hidden sm:inline">CPU {stats.totalCpu.toFixed(1)}%</span>
                <span className="hidden sm:inline" aria-hidden>
                  ·
                </span>
                <span className="hidden sm:inline">内存 {fmtMem(stats.totalMem)}</span>
              </>
            )}
          </>
        }
        flush
      >
        {!compact && (
          <div className="flex items-center gap-2 px-3 pt-3 pb-3 sm:px-4">
            <div className="relative min-w-0 flex-1">
              <RiSearchLine
                className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-foreground/50"
                aria-hidden
              />
              <input
                type="text"
                aria-label="搜索进程"
                placeholder="搜索进程名、PID、PPID…"
                value={search}
                onChange={(e) => {
                  setSearch(e.target.value);
                  setPage(1);
                }}
                className="dm-input dm-search-input w-full"
              />
              {search && (
                <button
                  type="button"
                  aria-label="清空搜索"
                  onClick={() => {
                    setSearch('');
                    setPage(1);
                  }}
                  className="absolute right-1.5 top-1/2 flex h-7 w-7 -translate-y-1/2 items-center justify-center rounded-md text-foreground/55 hover:bg-default-100 hover:text-foreground"
                >
                  <RiCloseLine className="h-3.5 w-3.5" aria-hidden />
                </button>
              )}
            </div>
            <span className="hidden shrink-0 font-mono text-[11px] whitespace-nowrap text-muted sm:inline">
              {search ? `匹配 ${filtered.length}` : '按列头排序'}
            </span>
          </div>
        )}

        {/* 表格 */}
        <div className="min-h-0 flex-1 overflow-x-auto overscroll-contain">
          <table className="w-full text-left" aria-label="进程列表">
            <thead>
              <tr className="dm-table-head border-y border-default-100">
                {!compact && (
                  <ThSort
                    col="pid"
                    label="PID"
                    sortKey={sortKey}
                    sortDir={sortDir}
                    onSort={toggleSort}
                    className="hidden pl-4 sm:table-cell sm:pl-5"
                  />
                )}
                <ThSort
                  col="name"
                  label="名称"
                  sortKey={sortKey}
                  sortDir={sortDir}
                  onSort={toggleSort}
                  align="text-left"
                  className="w-full pl-3 sm:pl-2"
                />
                <ThSort
                  col="status"
                  label="状态"
                  sortKey={sortKey}
                  sortDir={sortDir}
                  onSort={toggleSort}
                />
                <ThSort
                  col="cpu_usage"
                  label="CPU%"
                  sortKey={sortKey}
                  sortDir={sortDir}
                  onSort={toggleSort}
                />
                <ThSort
                  col="memory_mb"
                  label="内存"
                  sortKey={sortKey}
                  sortDir={sortDir}
                  onSort={toggleSort}
                />
                {!compact && (
                  <ThSort
                    col="threads"
                    label="线程"
                    sortKey={sortKey}
                    sortDir={sortDir}
                    onSort={toggleSort}
                    className="hidden sm:table-cell"
                  />
                )}
                {!compact && (
                  <ThSort
                    col="ppid"
                    label="PPID"
                    sortKey={sortKey}
                    sortDir={sortDir}
                    onSort={toggleSort}
                    className="hidden md:table-cell"
                  />
                )}
                {!compact && (
                  <th
                    scope="col"
                    className="px-3 pr-4 text-right font-mono text-[10.5px] font-medium whitespace-nowrap text-muted sm:pr-5 sm:text-[11px]"
                  >
                    操作
                  </th>
                )}
              </tr>
            </thead>
            <tbody>
              {paged.map((p) => (
                <tr
                  key={p.pid}
                  className={`dm-table-row border-b border-default-100 ${
                    actionPid === p.pid ? 'dm-table-row-selected' : ''
                  }`}
                >
                  {!compact && (
                    <td className="hidden py-2 pl-4 text-right font-mono text-[10.5px] whitespace-nowrap text-muted sm:table-cell sm:pl-5 sm:text-[11px]">
                      {p.pid}
                    </td>
                  )}
                  <td className="max-w-0 py-2 pl-3 sm:pl-2" title={p.name}>
                    <span className="block truncate font-mono text-[11.5px] font-medium sm:text-[12px]">
                      {p.name}
                    </span>
                    {!compact && (
                      <span className="block font-mono text-[10px] text-muted sm:hidden">
                        PID {p.pid}
                        {p.threads ? ` · ${p.threads} 线程` : ''}
                      </span>
                    )}
                  </td>
                  <td className="py-2 pr-2 text-right whitespace-nowrap">
                    <Chip size="sm" color={statusColor(p.status)} variant="secondary">
                      {statusLabel(p.status)}
                    </Chip>
                  </td>
                  <td
                    className="py-2 pr-2 text-right font-mono text-[10.5px] tabular-nums whitespace-nowrap sm:text-[11px]"
                    style={{
                      color:
                        p.cpu_usage > 50
                          ? 'var(--danger)'
                          : p.cpu_usage > 20
                            ? 'var(--warning)'
                            : undefined,
                    }}
                  >
                    {p.cpu_usage.toFixed(1)}%
                  </td>
                  <td
                    className="py-2 pr-2 text-right font-mono text-[10.5px] tabular-nums whitespace-nowrap sm:text-[11px]"
                    style={{ color: p.memory_mb > 500 ? 'var(--warning)' : undefined }}
                  >
                    {fmtMem(p.memory_mb)}
                  </td>
                  {!compact && (
                    <>
                      <td className="hidden py-2 pr-2 text-right font-mono text-[10.5px] whitespace-nowrap text-muted sm:table-cell sm:text-[11px]">
                        {p.threads}
                      </td>
                      <td className="hidden py-2 pr-2 text-right font-mono text-[10.5px] whitespace-nowrap text-muted md:table-cell sm:text-[11px]">
                        {p.ppid}
                      </td>
                      <td className="py-2 pr-4 text-right whitespace-nowrap sm:pr-5">
                        <button
                          type="button"
                          aria-label={`操作进程 ${p.name}（PID ${p.pid}）`}
                          onClick={() => {
                            setActionPid(p.pid);
                            setActionMsg(null);
                          }}
                          className="dm-fm-iconbtn inline-flex h-8 items-center justify-center rounded-lg border border-default-200 px-2.5 font-mono text-[11px] text-foreground/75 transition-colors hover:border-accent/40 hover:bg-accent/10 hover:text-accent"
                        >
                          操作
                        </button>
                      </td>
                    </>
                  )}
                </tr>
              ))}
              {filtered.length === 0 && (
                <tr>
                  <td
                    colSpan={compact ? 4 : 8}
                    className="py-8 text-center font-mono text-[11.5px] text-muted"
                  >
                    {search ? '没有匹配的进程' : '暂无进程数据'}
                  </td>
                </tr>
              )}
            </tbody>
          </table>
        </div>

        {/* 分页 */}
        {!compact && totalPages > 1 && (
          <div className="flex flex-wrap items-center justify-between gap-2 border-t border-default-100 px-3 py-2.5 sm:px-4">
            <span className="font-mono text-[10.5px] text-muted">
              {filtered.length} 个结果 · 第 {safePage}/{totalPages} 页
            </span>
            <div className="dm-seg" role="group" aria-label="分页">
              <button
                type="button"
                className="dm-seg__btn"
                aria-label="第一页"
                disabled={safePage <= 1}
                onClick={() => setPage(1)}
              >
                «
              </button>
              <button
                type="button"
                className="dm-seg__btn"
                aria-label="上一页"
                disabled={safePage <= 1}
                onClick={() => setPage((p) => Math.max(1, p - 1))}
              >
                ‹
              </button>
              {(() => {
                const pages: number[] = [];
                const start = Math.max(1, safePage - 2);
                const end = Math.min(totalPages, safePage + 2);
                for (let i = start; i <= end; i++) pages.push(i);
                return pages.map((i) => (
                  <button
                    key={i}
                    type="button"
                    className="dm-seg__btn"
                    aria-pressed={i === safePage}
                    aria-label={`第 ${i} 页`}
                    onClick={() => setPage(i)}
                  >
                    {i}
                  </button>
                ));
              })()}
              <button
                type="button"
                className="dm-seg__btn"
                aria-label="下一页"
                disabled={safePage >= totalPages}
                onClick={() => setPage((p) => Math.min(totalPages, p + 1))}
              >
                ›
              </button>
              <button
                type="button"
                className="dm-seg__btn"
                aria-label="最后一页"
                disabled={safePage >= totalPages}
                onClick={() => setPage(totalPages)}
              >
                »
              </button>
            </div>
          </div>
        )}
      </Panel>

      {actionPid !== null && (
        <div className="dm-modal-backdrop" onClick={actionLoading ? undefined : closeSheet}>
          <div
            className="dm-modal"
            role="dialog"
            aria-modal="true"
            aria-label={`进程操作 PID ${actionPid}`}
            onClick={(e) => e.stopPropagation()}
          >
            <div className="dm-modal__grip" aria-hidden="true" />
            <div className="p-4 sm:p-5">
              <div className="mb-3 flex items-center justify-between gap-3">
                <h3 className="text-[15px] font-semibold">进程操作</h3>
                <button
                  type="button"
                  aria-label="关闭"
                  onClick={closeSheet}
                  disabled={actionLoading}
                  className="dm-fm-iconbtn inline-flex h-9 w-9 items-center justify-center rounded-lg text-foreground/60 hover:bg-default-100 hover:text-foreground"
                >
                  <RiCloseLine className="h-4 w-4" aria-hidden />
                </button>
              </div>

              <div className="dm-inset px-3 py-2.5">
                <div className="truncate font-mono text-[13px] font-semibold">
                  {actionTarget?.name ?? '进程已退出'}
                </div>
                <div className="mt-1 font-mono text-[11px] text-muted">
                  PID {actionPid}
                  {actionTarget
                    ? ` · ${statusLabel(actionTarget.status)} · CPU ${actionTarget.cpu_usage.toFixed(1)}% · ${fmtMem(actionTarget.memory_mb)}`
                    : ''}
                </div>
              </div>

              <div className="mt-3 grid grid-cols-2 gap-2">
                {SIGNALS.map((s) => (
                  <Button
                    key={s.key}
                    size="md"
                    variant={s.variant}
                    isDisabled={actionLoading || !actionTarget}
                    onPress={() => handleSignal(actionPid, s.key)}
                    className="w-full justify-center font-mono text-xs"
                  >
                    {s.label}
                  </Button>
                ))}
              </div>

              {actionMsg && (
                <div
                  role="status"
                  aria-live="polite"
                  className={`mt-3 rounded-lg px-3 py-2 font-mono text-[11.5px] ${
                    actionMsg.type === 'ok'
                      ? 'bg-success/10 text-success'
                      : 'bg-danger/10 text-danger'
                  }`}
                >
                  {actionMsg.text}
                </div>
              )}

              <p className="mt-3 font-mono text-[10.5px] leading-relaxed text-muted">
                向进程发送信号。SIGKILL 会立即结束进程，未写入磁盘的数据可能丢失。
              </p>
            </div>
          </div>
        </div>
      )}
    </>
  );
}

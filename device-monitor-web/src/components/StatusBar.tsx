import { Chip } from '@heroui/react';
import { fmtUptime } from './utils';

export type AppPage = 'monitor' | 'terminal' | 'files' | 'nfc';

const PAGE_LABELS: Record<AppPage, string> = {
  monitor: '监控',
  terminal: '终端',
  files: '文件',
  nfc: 'NFC',
};

interface StatusBarProps {
  connected: boolean;
  uptime: number;
  theme: 'dark' | 'light';
  page: AppPage;
  onThemeChange: (theme: 'dark' | 'light') => void;
  onPageChange: (page: AppPage) => void;
  /** 界面刷新间隔（秒）：1/3/5/10，驱动采集心跳、WS 推送与 DRM 屏 */
  refreshSecs: number;
  onRefreshChange: (secs: number) => void;
}

/** 分段开关：选中项用 accent 反白 */
function NavGroup<T extends string>({
  value,
  options,
  labels,
  onChange,
  ariaLabel,
}: {
  value: T;
  options: readonly T[];
  labels: Record<T, string>;
  onChange: (v: T) => void;
  ariaLabel: string;
}) {
  return (
    <div
      className="flex items-center gap-0.5 rounded-lg border border-default-200 bg-default-100 p-0.5"
      role="group"
      aria-label={ariaLabel}
    >
      {options.map((opt) => (
        <button
          key={opt}
          type="button"
          onClick={() => onChange(opt)}
          aria-pressed={value === opt}
          className={`rounded-md px-2 py-1 font-mono text-[10px] font-medium whitespace-nowrap transition-colors sm:px-2.5 sm:text-[11px] ${
            value === opt
              ? 'bg-accent text-accent-foreground shadow-sm'
              : 'text-foreground/55 hover:bg-default-200 hover:text-foreground/90'
          }`}
        >
          {labels[opt]}
        </button>
      ))}
    </div>
  );
}

/** 刷新间隔档位（秒），与后端 REFRESH_CHOICES 对齐 */
const REFRESH_OPTIONS = ['1', '3', '5', '10'] as const;
type RefreshOption = (typeof REFRESH_OPTIONS)[number];
const REFRESH_LABELS: Record<RefreshOption, string> = {
  '1': '1s',
  '3': '3s',
  '5': '5s',
  '10': '10s',
};

export function StatusBar({
  connected,
  uptime,
  theme,
  page,
  onThemeChange,
  onPageChange,
  refreshSecs,
  onRefreshChange,
}: StatusBarProps) {
  return (
    <header className="relative z-20 shrink-0 border-b border-default-200/70 bg-background">
      {/* 中轴对称的收边高光 */}
      <div
        aria-hidden
        className="pointer-events-none absolute inset-x-0 bottom-0 h-px"
        style={{
          background:
            'linear-gradient(to right, transparent, color-mix(in oklab, var(--accent) 45%, transparent), transparent)',
        }}
      />

      <div className="mx-auto grid w-full max-w-[1760px] grid-cols-[1fr_auto] items-center gap-x-2 gap-y-2 px-3 py-2 sm:gap-x-4 sm:px-4 sm:py-2.5 md:grid-cols-[1fr_auto_1fr] lg:px-5">
        {/* 左：标识（手机第 1 行左） */}
        <div className="col-start-1 row-start-1 flex min-w-0 items-center gap-2 sm:gap-3">
          <span
            aria-hidden
            className="size-2 shrink-0 rounded-[2px]"
            style={{
              background: 'var(--accent)',
              boxShadow: '0 0 8px color-mix(in oklab, var(--accent) 60%, transparent)',
            }}
          />
          <h1 className="shrink-0 text-sm font-semibold tracking-tight sm:text-base">设备监控</h1>
          <span className="dm-sub hidden lg:inline">Mi Mix 3</span>
          {page === 'monitor' && (
            <Chip size="sm" color="accent" variant="secondary" className="hidden xl:flex">
              实时
            </Chip>
          )}
        </div>

        {/* 中：页面切换。手机第 2 行放页面切换 + 刷新档位，md+ 回到中间列并严格居中 */}
        <div className="col-span-2 row-start-2 flex items-center justify-center gap-2 md:col-span-1 md:col-start-2 md:row-start-1">
          <NavGroup
            value={page}
            options={['monitor', 'terminal', 'files', 'nfc'] as const}
            labels={PAGE_LABELS}
            onChange={onPageChange}
            ariaLabel="页面切换"
          />
          {(REFRESH_OPTIONS as readonly string[]).includes(String(refreshSecs)) && (
            <div className="md:hidden">
              <NavGroup
                value={String(refreshSecs) as RefreshOption}
                options={REFRESH_OPTIONS}
                labels={REFRESH_LABELS}
                onChange={(v) => onRefreshChange(Number(v))}
                ariaLabel="刷新间隔"
              />
            </div>
          )}
        </div>

        {/* 右：状态（手机第 1 行右） */}
        <div className="col-start-2 row-start-1 flex min-w-0 items-center justify-end gap-2 font-mono text-[10px] text-foreground/60 sm:gap-3 sm:text-xs md:col-start-3">
          {page === 'monitor' && <span className="hidden lg:inline">运行 {fmtUptime(uptime)}</span>}
          <span className="flex shrink-0 items-center gap-1.5">
            <span className={`dm-live ${connected ? '' : 'dm-live--down'}`} />
            <span className="hidden sm:inline">{connected ? '已连接' : '断开'}</span>
          </span>
          {(REFRESH_OPTIONS as readonly string[]).includes(String(refreshSecs)) && (
            <div className="hidden md:block">
              <NavGroup
                value={String(refreshSecs) as RefreshOption}
                options={REFRESH_OPTIONS}
                labels={REFRESH_LABELS}
                onChange={(v) => onRefreshChange(Number(v))}
                ariaLabel="刷新间隔"
              />
            </div>
          )}
          <NavGroup
            value={theme}
            options={['light', 'dark'] as const}
            labels={{ light: '浅色', dark: '深色' }}
            onChange={onThemeChange}
            ariaLabel="主题切换"
          />
        </div>
      </div>
    </header>
  );
}

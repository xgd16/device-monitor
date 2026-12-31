import type { CSSProperties, ReactNode } from 'react';
import {
  RiFolderOpenLine,
  RiMoonLine,
  RiPulseLine,
  RiRefreshLine,
  RiScanLine,
  RiSunLine,
  RiTerminalBoxLine,
} from '@remixicon/react';
import { fmtUptime } from './utils';

export type AppPage = 'monitor' | 'terminal' | 'files' | 'nfc';

const PAGES: { id: AppPage; label: string; icon: typeof RiPulseLine }[] = [
  { id: 'monitor', label: '监控', icon: RiPulseLine },
  { id: 'terminal', label: '终端', icon: RiTerminalBoxLine },
  { id: 'files', label: '文件', icon: RiFolderOpenLine },
  { id: 'nfc', label: 'NFC', icon: RiScanLine },
];

/** 品牌信号标记：方框里的示波脉冲 */
export function BrandGlyph({ size = 18 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" aria-hidden="true">
      <path
        d="M2.5 12.5h4.2l2.3-6.4 3.6 12.2 2.7-8.3 1.7 2.5h4.5"
        stroke="currentColor"
        strokeWidth="2"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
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

interface AppShellProps {
  connected: boolean;
  uptime: number;
  theme: 'dark' | 'light';
  page: AppPage;
  onThemeChange: (theme: 'dark' | 'light') => void;
  onPageChange: (page: AppPage) => void;
  /** 界面刷新间隔（秒）：1/3/5/10，驱动采集心跳、WS 推送与 DRM 屏 */
  refreshSecs: number;
  onRefreshChange: (secs: number) => void;
  children: ReactNode;
}

export function AppShell({
  connected,
  uptime,
  theme,
  page,
  onThemeChange,
  onPageChange,
  refreshSecs,
  onRefreshChange,
  children,
}: AppShellProps) {
  const activeIdx = Math.max(
    0,
    PAGES.findIndex((p) => p.id === page),
  );
  const refreshIndex = REFRESH_OPTIONS.indexOf(String(refreshSecs) as RefreshOption);
  const cycleRefresh = () => {
    const next = REFRESH_OPTIONS[(refreshIndex + 1) % REFRESH_OPTIONS.length] ?? '3';
    onRefreshChange(Number(next));
  };
  const nextTheme = theme === 'dark' ? 'light' : 'dark';
  const toggleTheme = () => onThemeChange(nextTheme);

  return (
    <div className="dm-shell">
      {/* 平板 / 桌面：左侧仪表机架 */}
      <aside className="dm-sidebar" aria-label="侧边导航">
        <div className="dm-sidebar__top">
          <span className="dm-brandmark" aria-hidden="true">
            <BrandGlyph size={18} />
          </span>
          <span className="dm-sidebar__brandtext">
            <strong>设备监控</strong>
            <span>Mi Mix 3 · signal desk</span>
          </span>
        </div>

        <nav
          className="dm-sidebar__nav"
          aria-label="主导航"
          style={{ '--dm-idx': activeIdx } as CSSProperties}
        >
          <span className="dm-nav-indicator" aria-hidden="true" />
          {PAGES.map((p) => {
            const Icon = p.icon;
            return (
              <button
                key={p.id}
                type="button"
                className="dm-nav-item"
                aria-current={page === p.id ? 'page' : undefined}
                aria-label={p.label}
                title={p.label}
                onClick={() => onPageChange(p.id)}
              >
                <Icon aria-hidden="true" />
                <span>{p.label}</span>
              </button>
            );
          })}
        </nav>

        <div className="dm-sidebar__foot">
          <div className="dm-sidebar__meta">
            <span>
              运行 <strong>{fmtUptime(uptime)}</strong>
            </span>
            <span>
              刷新 <strong>{refreshSecs}s</strong> · 数据保留 7 天
            </span>
          </div>

          <div className="dm-sidebar__controls">
            <span className="dm-sidebar__label">刷新间隔</span>
            <button
              type="button"
              className="dm-iconbtn dm-sidebar__refresh-cycle"
              onClick={cycleRefresh}
              aria-label={`刷新间隔 ${refreshSecs} 秒，点击切换`}
              title="刷新间隔"
            >
              <span className="flex items-center gap-1 font-mono text-[11px]">
                <RiRefreshLine className="h-4 w-4" aria-hidden="true" />
                {refreshSecs}s
              </span>
            </button>
            <div className="dm-seg dm-sidebar__refresh-seg" role="group" aria-label="刷新间隔">
              {REFRESH_OPTIONS.map((opt) => (
                <button
                  key={opt}
                  type="button"
                  className="dm-seg__btn"
                  aria-pressed={String(refreshSecs) === opt}
                  onClick={() => onRefreshChange(Number(opt))}
                >
                  {REFRESH_LABELS[opt]}
                </button>
              ))}
            </div>

            <button
              type="button"
              className="dm-iconbtn dm-sidebar__theme"
              onClick={toggleTheme}
              aria-label={theme === 'dark' ? '切换到浅色主题' : '切换到深色主题'}
              title={theme === 'dark' ? '切换到浅色' : '切换到深色'}
            >
              {theme === 'dark' ? (
                <RiSunLine className="h-[18px] w-[18px]" aria-hidden="true" />
              ) : (
                <RiMoonLine className="h-[18px] w-[18px]" aria-hidden="true" />
              )}
              <span className="dm-sidebar__theme-label">{theme === 'dark' ? '浅色' : '深色'}</span>
            </button>

            <span
              className="dm-sidebar__status"
              role="status"
              aria-label={connected ? '已连接' : '已断开'}
            >
              <span className={`dm-live ${connected ? '' : 'dm-live--down'}`} />
              <span className="dm-sidebar__status-label">
                {connected ? '实时链路在线' : '实时链路断开'}
              </span>
            </span>
          </div>
        </div>
      </aside>

      <div className="dm-main">
        <h1 className="dm-sr-only">Mi Mix 3 设备监控</h1>
        {/* 手机：紧凑顶部应用栏 */}
        <header className="dm-topbar">
          <div className="dm-brand">
            <span className="dm-brandmark" aria-hidden="true">
              <BrandGlyph size={17} />
            </span>
            <span className="dm-brandname">
              <strong>设备监控</strong>
              <span>Mi Mix 3</span>
            </span>
          </div>

          <div className="ml-auto flex items-center gap-1.5">
            <span
              className="dm-topbar__status"
              role="status"
              aria-label={connected ? '已连接' : '已断开'}
            >
              <span className={`dm-live ${connected ? '' : 'dm-live--down'}`} />
              <span className="hidden min-[380px]:inline">{connected ? '在线' : '断开'}</span>
            </span>
            <button
              type="button"
              className="dm-iconbtn"
              onClick={cycleRefresh}
              aria-label={`刷新间隔 ${refreshSecs} 秒，点击切换`}
              title="刷新间隔"
            >
              <span className="flex items-center gap-1 px-2 font-mono text-[11px]">
                <RiRefreshLine className="h-3.5 w-3.5" aria-hidden="true" />
                {refreshSecs}s
              </span>
            </button>
            <button
              type="button"
              className="dm-iconbtn"
              onClick={toggleTheme}
              aria-label={theme === 'dark' ? '切换到浅色主题' : '切换到深色主题'}
              title={theme === 'dark' ? '切换到浅色' : '切换到深色'}
            >
              {theme === 'dark' ? (
                <RiSunLine className="h-[17px] w-[17px]" aria-hidden="true" />
              ) : (
                <RiMoonLine className="h-[17px] w-[17px]" aria-hidden="true" />
              )}
            </button>
          </div>
        </header>

        {children}
      </div>

      {/* 手机：底部标签栏 */}
      <nav className="dm-tabbar" aria-label="主导航">
        <span
          className="dm-tabbar__indicator"
          aria-hidden="true"
          style={{ '--dm-idx': activeIdx } as CSSProperties}
        >
          <span />
        </span>
        <div className="dm-tabbar__grid">
          {PAGES.map((p) => {
            const Icon = p.icon;
            return (
              <button
                key={p.id}
                type="button"
                className="dm-tab"
                aria-current={page === p.id ? 'page' : undefined}
                onClick={() => onPageChange(p.id)}
              >
                <Icon aria-hidden="true" />
                <span>{p.label}</span>
              </button>
            );
          })}
        </div>
      </nav>
    </div>
  );
}

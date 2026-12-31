import { useEffect, useRef, useState } from 'react';
import {
  RiArrowRightSLine,
  RiCheckLine,
  RiCloseLine,
  RiEditLine,
  RiHome4Line,
} from '@remixicon/react';

interface PathAddressBarProps {
  path: string;
  onNavigate: (path: string) => void;
  breadcrumbs: { label: string; path: string }[];
  /** 左侧被挤压成窄列时只保留最后一级路径 */
  compact?: boolean;
}

function normalizePath(input: string): string {
  let p = input.trim();
  if (!p) return '/';
  if (!p.startsWith('/')) p = `/${p}`;
  p = p.replace(/\/+/g, '/');
  if (p.length > 1 && p.endsWith('/')) p = p.slice(0, -1);
  return p;
}

const iconBtn =
  'dm-fm-iconbtn inline-flex h-9 w-9 shrink-0 items-center justify-center rounded-lg transition-colors';

/**
 * 单行地址栏：默认是面包屑，点铅笔才变成输入框。
 * 不再同时显示输入框 + 面包屑 + "编辑" + "前往"（旧版四套功能叠在一起）。
 */
export function PathAddressBar({
  path,
  onNavigate,
  breadcrumbs,
  compact = false,
}: PathAddressBarProps) {
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState(path);
  const inputRef = useRef<HTMLInputElement>(null);
  const endRef = useRef<HTMLSpanElement>(null);

  useEffect(() => {
    if (editing) {
      inputRef.current?.focus();
      inputRef.current?.select();
    }
  }, [editing]);

  // 路径变深时把当前目录滚到可见区域，避免只看到开头几级
  useEffect(() => {
    if (!editing) endRef.current?.scrollIntoView({ block: 'nearest', inline: 'end' });
  }, [path, editing]);

  const startEdit = () => {
    setDraft(path);
    setEditing(true);
  };

  const cancel = () => {
    setDraft(path);
    setEditing(false);
  };

  const submit = () => {
    const next = normalizePath(draft);
    setEditing(false);
    setDraft(next);
    if (next !== path) onNavigate(next);
  };

  // 窄列/手机宽度只显示最后两级（窄列只显示最后一级），其余折叠成 …，避免横向滚动把某个目录名切成半个
  const tail = compact ? 1 : 2;
  const hiddenCount = Math.max(0, breadcrumbs.length - 1 - tail);

  return (
    <div className="flex shrink-0 items-center gap-0.5 border-b border-default-200 px-1.5 py-1 sm:gap-1 sm:px-3 sm:py-1.5">
      {editing ? (
        <>
          <RiHome4Line className="ml-1 h-4 w-4 shrink-0 text-foreground/50" aria-hidden />
          <input
            ref={inputRef}
            aria-label="当前路径"
            type="text"
            inputMode="url"
            autoComplete="off"
            spellCheck={false}
            className="dm-input dm-path-input min-w-0 flex-1 font-mono"
            value={draft}
            onChange={(e) => setDraft(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') submit();
              else if (e.key === 'Escape') cancel();
            }}
          />
          <button
            type="button"
            aria-label="前往"
            title="前往"
            onClick={submit}
            className={`${iconBtn} text-accent hover:bg-accent/10`}
          >
            <RiCheckLine className="h-4 w-4" aria-hidden />
          </button>
          <button
            type="button"
            aria-label="取消编辑"
            title="取消"
            onClick={cancel}
            className={`${iconBtn} text-foreground/60 hover:bg-default-100 hover:text-foreground`}
          >
            <RiCloseLine className="h-4 w-4" aria-hidden />
          </button>
        </>
      ) : (
        <>
          <button
            type="button"
            aria-label="根目录"
            title="/"
            onClick={() => onNavigate('/')}
            className={`${iconBtn} ${
              path === '/'
                ? 'bg-accent/10 text-accent'
                : 'text-foreground/60 hover:bg-default-100 hover:text-foreground'
            }`}
          >
            <RiHome4Line className="h-4 w-4" aria-hidden />
          </button>
          <nav
            aria-label="路径"
            title={path}
            className="dm-path-scroll flex min-w-0 flex-1 items-center overflow-x-auto whitespace-nowrap"
          >
            {hiddenCount > 0 && (
              <span
                className={`shrink-0 items-center ${compact ? 'flex' : 'flex sm:hidden'}`}
                title="更上层目录已折叠"
              >
                <RiArrowRightSLine
                  className="h-3.5 w-3.5 shrink-0 text-foreground/35"
                  aria-hidden
                />
                <span className="px-1.5 py-1 text-xs text-muted">…</span>
              </span>
            )}
            {breadcrumbs.slice(1).map((c, idx) => {
              const visibleOnMobile = idx + 1 >= breadcrumbs.length - tail;
              const current = c.path === path;
              return (
                <span
                  key={c.path}
                  className={`${
                    visibleOnMobile ? 'flex' : compact ? 'hidden' : 'hidden sm:flex'
                  } shrink-0 items-center`}
                >
                  <RiArrowRightSLine
                    className="h-3.5 w-3.5 shrink-0 text-foreground/35"
                    aria-hidden
                  />
                  <button
                    type="button"
                    onClick={() => onNavigate(c.path)}
                    aria-current={current ? 'location' : undefined}
                    title={c.path}
                    className={`max-w-[42vw] truncate rounded-lg px-2 py-1.5 text-[12.5px] transition-colors hover:bg-default-100 sm:max-w-[220px] ${
                      current ? 'bg-accent/10 font-semibold text-accent' : 'text-foreground/70'
                    }`}
                  >
                    {c.label}
                  </button>
                </span>
              );
            })}
            <span ref={endRef} aria-hidden />
          </nav>
          <button
            type="button"
            aria-label="编辑路径"
            title="编辑路径"
            onClick={startEdit}
            className={`${iconBtn} text-foreground/60 hover:bg-default-100 hover:text-foreground`}
          >
            <RiEditLine className="h-4 w-4" aria-hidden />
          </button>
        </>
      )}
    </div>
  );
}

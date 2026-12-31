import {
  useState,
  useEffect,
  useCallback,
  useMemo,
  useRef,
  type MouseEvent,
  type PointerEvent,
} from 'react';
import { Card, Button, Switch } from '@heroui/react';
import {
  RiAddLine,
  RiArrowDownSLine,
  RiArrowLeftLine,
  RiArrowUpLine,
  RiBracesLine,
  RiClipboardLine,
  RiCloseLine,
  RiDeleteBinLine,
  RiDownloadLine,
  RiEyeLine,
  RiEyeOffLine,
  RiFileCodeLine,
  RiFileCopyLine,
  RiFileLine,
  RiFilePdfLine,
  RiFileZipLine,
  RiFolderAddLine,
  RiFolderFill,
  RiFolderLine,
  RiGridLine,
  RiHtml5Line,
  RiImageLine,
  RiInboxUnarchiveLine,
  RiLinksLine,
  RiListUnordered,
  RiMarkdownLine,
  RiMore2Line,
  RiMovieLine,
  RiMusicLine,
  RiRefreshLine,
  RiScissorsCutLine,
  RiSearchLine,
  RiTableLine,
  RiUpload2Line,
  RiFileAddLine,
  RiFileSearchLine,
  RiLoader4Line,
  RiPencilLine,
  RiLayoutRightLine,
} from '@remixicon/react';
import type { DirSizeInfo, FileEntry, SizeScanStatus } from '../types';
import {
  listFiles,
  uploadFiles,
  downloadUrl,
  thumbUrl,
  previewUrl,
  mkdir,
  renameFile,
  moveFile,
  copyFile,
  deleteFile,
  writeFile,
  compressFiles,
  extractFiles,
  startDirSizeScan,
  dirSizeScanStatus,
  cancelDirSizeScan,
  type ArchiveFormat,
  errorMessage,
} from '../api';
import { PathAddressBar } from './PathAddressBar';
import { FilePreviewPane } from './FilePreviewPane';
import {
  isPreviewable,
  isArchiveFile,
  isThumbableImage,
  isImageFile,
  getPreviewKind,
} from '../utils/filePreview';
import { guessLangFromFilename } from '../utils/highlightCode';

type SortKey = 'name' | 'size' | 'modified' | 'mode';
type SortDir = 'asc' | 'desc';
type ViewMode = 'list' | 'grid';
type ClipboardItem = { mode: 'copy' | 'cut'; entries: FileEntry[] };
type OpenFileTab = { path: string; entry: FileEntry; dirty: boolean };

const MAX_OPEN_TABS = 12;

const LS_PATH = 'dm-fm-path';
const LS_VIEW = 'dm-fm-view';
const LS_SORT = 'dm-fm-sort';
const LS_HIDDEN = 'dm-fm-hidden';
const MAX_UPLOAD = 4 * 1024 * 1024 * 1024;

function readLS(key: string): string | null {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}
function writeLS(key: string, value: string) {
  try {
    localStorage.setItem(key, value);
  } catch {
    /* ignore */
  }
}

function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
  return `${(bytes / 1024 / 1024 / 1024).toFixed(2)} GB`;
}

function formatTime(ts: number): string {
  if (!ts) return '-';
  return new Date(ts * 1000).toLocaleString('zh-CN', {
    year: 'numeric',
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
    hour12: false,
  });
}

function joinPath(dir: string, name: string): string {
  return dir === '/' ? `/${name}` : `${dir}/${name}`;
}

function defaultCompressOutput(paths: string[], dirPath: string, format: ArchiveFormat): string {
  const dir = dirPath === '/' ? '' : dirPath;
  const join = (name: string) => (dir ? `${dir}/${name}` : `/${name}`);
  const baseName =
    paths.length === 1 ? (paths[0].split('/').filter(Boolean).pop() ?? 'archive') : 'archive';
  return `${join(baseName)}.${format}`;
}

function isCoarsePointer(): boolean {
  return typeof window !== 'undefined' && window.matchMedia?.('(pointer: coarse)').matches;
}

function triggerDownload(path: string, name: string) {
  const a = document.createElement('a');
  a.href = downloadUrl(path);
  a.download = name;
  a.rel = 'noopener';
  document.body.appendChild(a);
  a.click();
  a.remove();
}

function FileTypeIcon({
  entry,
  className = 'w-4 h-4 shrink-0',
}: {
  entry: FileEntry;
  className?: string;
}) {
  if (entry.is_symlink)
    return <RiLinksLine className={`${className} text-sky-400/70`} aria-hidden />;
  if (entry.is_dir)
    return <RiFolderFill className={`${className} text-amber-500/80`} aria-hidden />;
  const kind = getPreviewKind(entry.name);
  switch (kind) {
    case 'image':
      return <RiImageLine className={`${className} text-emerald-500/70`} aria-hidden />;
    case 'video':
      return <RiMovieLine className={`${className} text-fuchsia-500/70`} aria-hidden />;
    case 'audio':
      return <RiMusicLine className={`${className} text-pink-500/70`} aria-hidden />;
    case 'pdf':
      return <RiFilePdfLine className={`${className} text-red-500/70`} aria-hidden />;
    case 'markdown':
      return <RiMarkdownLine className={`${className} text-sky-500/70`} aria-hidden />;
    case 'csv':
      return <RiTableLine className={`${className} text-teal-500/70`} aria-hidden />;
    case 'json':
      return <RiBracesLine className={`${className} text-amber-400/80`} aria-hidden />;
    case 'html':
      return <RiHtml5Line className={`${className} text-orange-500/70`} aria-hidden />;
    case 'archive':
      return <RiFileZipLine className={`${className} text-violet-500/80`} aria-hidden />;
    case 'text':
      return guessLangFromFilename(entry.name) ? (
        <RiFileCodeLine className={`${className} text-indigo-400/70`} aria-hidden />
      ) : (
        <RiFileLine className={className} aria-hidden />
      );
    default:
      return <RiFileLine className={className} aria-hidden />;
  }
}

function IconBtn({
  label,
  onClick,
  danger,
  className,
  children,
}: {
  label: string;
  onClick: () => void;
  danger?: boolean;
  className?: string;
  children: React.ReactNode;
}) {
  return (
    <button
      type="button"
      title={label}
      aria-label={label}
      onClick={(e) => {
        e.stopPropagation();
        onClick();
      }}
      className={`dm-fm-iconbtn inline-flex h-8 w-8 items-center justify-center rounded-lg transition-colors ${
        className ?? ''
      } ${
        danger
          ? 'text-danger hover:bg-danger/10'
          : 'text-foreground/65 hover:bg-default-100 hover:text-foreground active:bg-default-200'
      }`}
    >
      {children}
    </button>
  );
}

function SheetBtn({
  icon,
  label,
  onClick,
  danger,
  disabled,
}: {
  icon: React.ReactNode;
  label: string;
  onClick: () => void;
  danger?: boolean;
  disabled?: boolean;
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      disabled={disabled}
      className={`dm-sheet-btn w-full ${danger ? 'text-danger' : ''} ${
        disabled ? 'cursor-not-allowed opacity-45' : ''
      }`}
    >
      {icon}
      <span>{label}</span>
    </button>
  );
}

interface ModalProps {
  open: boolean;
  title: string;
  onClose: () => void;
  onConfirm: () => void;
  confirmLabel?: string;
  danger?: boolean;
  children: React.ReactNode;
}

function SimpleModal({
  open,
  title,
  onClose,
  onConfirm,
  confirmLabel = '确定',
  danger,
  children,
}: ModalProps) {
  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') onClose();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [open, onClose]);
  if (!open) return null;
  return (
    <div className="dm-modal-backdrop" onClick={onClose}>
      <div
        className="dm-modal"
        role="dialog"
        aria-modal="true"
        aria-label={title}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="dm-modal__grip" aria-hidden="true" />
        <div className="p-4 sm:p-5">
          <div className="mb-3 flex items-center justify-between gap-3">
            <h3 className="text-[15px] font-semibold">{title}</h3>
            <button
              type="button"
              aria-label="关闭"
              onClick={onClose}
              className="dm-fm-iconbtn inline-flex h-9 w-9 items-center justify-center rounded-lg text-foreground/60 hover:bg-default-100 hover:text-foreground"
            >
              <RiCloseLine className="h-4 w-4" aria-hidden />
            </button>
          </div>
          {children}
          <div className="mt-4 flex justify-end gap-2">
            <Button size="md" variant="ghost" onPress={onClose}>
              取消
            </Button>
            <Button size="md" variant={danger ? 'danger' : 'secondary'} onPress={onConfirm}>
              {confirmLabel}
            </Button>
          </div>
        </div>
      </div>
    </div>
  );
}

/** 单元格/卡片共用的长按 + 单击/双击逻辑 */
function usePressHandlers(
  onTap: (entry: FileEntry, e: MouseEvent | PointerEvent) => void,
  onLongPress: (entry: FileEntry) => void,
  onDouble?: (entry: FileEntry) => void,
) {
  const timer = useRef<number | null>(null);
  const longPressed = useRef(false);

  const clear = () => {
    if (timer.current != null) {
      window.clearTimeout(timer.current);
      timer.current = null;
    }
  };

  return {
    onPointerDown: (entry: FileEntry, e: PointerEvent) => {
      if ((e.target as HTMLElement).closest('button, input, a')) return;
      longPressed.current = false;
      clear();
      timer.current = window.setTimeout(() => {
        longPressed.current = true;
        onLongPress(entry);
      }, 500);
    },
    onPointerUp: clear,
    onPointerLeave: clear,
    onPointerCancel: clear,
    onClick: (entry: FileEntry, e: MouseEvent) => {
      if ((e.target as HTMLElement).closest('button, input, a')) return;
      clear();
      if (longPressed.current) {
        longPressed.current = false;
        return;
      }
      onTap(entry, e);
    },
    onDoubleClick: (entry: FileEntry) => {
      if (onDouble) onDouble(entry);
    },
  };
}

interface FileManagerProps {
  fullPage?: boolean;
  /** 页面是否可见；隐藏时保留标签状态，但停止后台目录扫描 */
  active?: boolean;
}

export function FileManager({ fullPage = false, active = true }: FileManagerProps) {
  const initialPath = readLS(LS_PATH) || '/';
  const [currentPath, setCurrentPath] = useState(initialPath);
  const [entries, setEntries] = useState<FileEntry[]>([]);
  const [parent, setParent] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [query, setQuery] = useState('');
  const [renderLimit, setRenderLimit] = useState(500);

  const [showHidden, setShowHidden] = useState(() => readLS(LS_HIDDEN) === '1');
  const [view, setView] = useState<ViewMode>(() => (readLS(LS_VIEW) === 'grid' ? 'grid' : 'list'));
  const [sortKey, setSortKey] = useState<SortKey>(() => {
    const v = readLS(LS_SORT);
    return v === 'size' || v === 'modified' || v === 'mode' ? v : 'name';
  });
  const [sortDir, setSortDir] = useState<SortDir>('asc');

  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [clipboard, setClipboard] = useState<ClipboardItem | null>(null);
  const [sheetEntry, setSheetEntry] = useState<FileEntry | null>(null);
  // 多标签：保留每个文件的完整预览/编辑状态；隐藏标签不卸载
  const [tabs, setTabs] = useState<OpenFileTab[]>([]);
  const [activeTabPath, setActiveTabPath] = useState<string | null>(null);
  // 手机端在“文件列表”和“预览面板”之间切换；桌面端始终并排
  const [mobileView, setMobileView] = useState<'list' | 'pane'>('list');
  const [thumbFailed, setThumbFailed] = useState<Set<string>>(new Set());

  const [renameTarget, setRenameTarget] = useState<FileEntry | null>(null);
  const [renameName, setRenameName] = useState('');
  const [newFileOpen, setNewFileOpen] = useState(false);
  const [newFileName, setNewFileName] = useState('');
  const [createMenuOpen, setCreateMenuOpen] = useState(false);
  const [mobileMoreOpen, setMobileMoreOpen] = useState(false);

  const [mkdirOpen, setMkdirOpen] = useState(false);
  const [mkdirName, setMkdirName] = useState('');
  const [deleteOpen, setDeleteOpen] = useState(false);
  const [deleteTargets, setDeleteTargets] = useState<FileEntry[]>([]);
  const [deleteRecursive, setDeleteRecursive] = useState(false);
  const [compressOpen, setCompressOpen] = useState(false);
  const [compressPaths, setCompressPaths] = useState<string[]>([]);
  const [compressFormat, setCompressFormat] = useState<ArchiveFormat>('zip');
  const [compressOutput, setCompressOutput] = useState('');
  const [extractOpen, setExtractOpen] = useState(false);
  const [extractTarget, setExtractTarget] = useState<FileEntry | null>(null);
  const [extractDest, setExtractDest] = useState('');
  const [extractOverwrite, setExtractOverwrite] = useState(false);
  const [uploadState, setUploadState] = useState<{ percent: number; label: string } | null>(null);
  const [dirSizes, setDirSizes] = useState<Record<string, DirSizeInfo>>({});
  const [scanJob, setScanJob] = useState<string | null>(null);
  const [scanStatus, setScanStatus] = useState<SizeScanStatus | null>(null);

  const fileInputRef = useRef<HTMLInputElement>(null);
  const tabsBarRef = useRef<HTMLDivElement>(null);
  const loadSeq = useRef(0);
  const lastIndexRef = useRef<number | null>(null);
  const scanJobRef = useRef<string | null>(null);
  const [dragOver, setDragOver] = useState(false);

  const applyList = useCallback(
    (data: { path: string; parent: string | null; entries: FileEntry[] }) => {
      setCurrentPath(data.path);
      setParent(data.parent);
      setEntries(data.entries);
      setSelected(new Set());
      setRenderLimit(500);
      writeLS(LS_PATH, data.path);
      // 只刷新当前目录里已打开标签的元数据（大小/时间），不影响其它目录的标签
      setTabs((prev) => {
        let changed = false;
        const next = prev.map((tab) => {
          const fresh = data.entries.find((e) => e.path === tab.path);
          if (!fresh) return tab;
          changed = true;
          return { ...tab, entry: fresh };
        });
        return changed ? next : prev;
      });
    },
    [],
  );

  const load = useCallback(
    async (path: string, opts?: { silent?: boolean }) => {
      const seq = ++loadSeq.current;
      if (!opts?.silent) setLoading(true);
      setError(null);
      try {
        const data = await listFiles(path);
        if (seq === loadSeq.current) applyList(data);
      } catch (e) {
        if (seq === loadSeq.current) setError(errorMessage(e, '加载目录失败'));
      } finally {
        if (seq === loadSeq.current) setLoading(false);
      }
    },
    [applyList],
  );

  // 底部抽屉（操作 / 新建 / 更多）支持 Esc 关闭
  useEffect(() => {
    if (sheetEntry === null && !createMenuOpen && !mobileMoreOpen) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return;
      setSheetEntry(null);
      setCreateMenuOpen(false);
      setMobileMoreOpen(false);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [sheetEntry, createMenuOpen, mobileMoreOpen]);

  // 首次加载：恢复上次目录，失效时回退 /
  useEffect(() => {
    let cancelled = false;
    (async () => {
      setLoading(true);
      try {
        const data = await listFiles(initialPath);
        if (!cancelled) applyList(data);
      } catch {
        try {
          const data = await listFiles('/');
          if (!cancelled) applyList(data);
        } catch (e) {
          if (!cancelled) setError(errorMessage(e, '加载目录失败'));
        }
      } finally {
        if (!cancelled) setLoading(false);
      }
    })();
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    writeLS(LS_VIEW, view);
  }, [view]);
  useEffect(() => {
    writeLS(LS_SORT, sortKey);
  }, [sortKey]);
  useEffect(() => {
    writeLS(LS_HIDDEN, showHidden ? '1' : '0');
  }, [showHidden]);

  useEffect(() => {
    scanJobRef.current = scanJob;
  }, [scanJob]);

  // 有未保存修改时，刷新/关闭页面先让浏览器确认
  const hasDirtyTabs = tabs.some((tab) => tab.dirty);
  useEffect(() => {
    if (!hasDirtyTabs) return;
    const onBeforeUnload = (e: BeforeUnloadEvent) => {
      e.preventDefault();
      e.returnValue = '';
    };
    window.addEventListener('beforeunload', onBeforeUnload);
    return () => window.removeEventListener('beforeunload', onBeforeUnload);
  }, [hasDirtyTabs]);

  // 轮询扫描进度；每完成一个顶层目录就把结果合并进 dirSizes，列表实时更新
  useEffect(() => {
    if (!scanJob) return;
    let cancelled = false;
    let timer: number | null = null;
    const tick = async () => {
      try {
        const status = await dirSizeScanStatus(scanJob);
        if (cancelled) return;
        setScanStatus(status);
        if (status.sizes) setDirSizes((prev) => ({ ...prev, ...status.sizes }));
        if (status.state === 'running') {
          timer = window.setTimeout(tick, 700);
        } else {
          setScanJob(null);
          if (status.state === 'error') setError('扫描失败，请检查目录权限');
        }
      } catch (e) {
        if (cancelled) return;
        setError(errorMessage(e, '获取扫描进度失败'));
        setScanJob(null);
      }
    };
    void tick();
    return () => {
      cancelled = true;
      if (timer != null) window.clearTimeout(timer);
    };
  }, [scanJob]);

  // 离开文件页时取消后台扫描，避免在别的页面里继续扫盘
  useEffect(() => {
    if (active) return;
    const job = scanJobRef.current;
    if (!job) return;
    void cancelDirSizeScan(job).catch(() => {});
    setScanJob(null);
    setScanStatus(null);
  }, [active]);

  // 组件卸载时同样取消扫描
  useEffect(
    () => () => {
      const job = scanJobRef.current;
      if (job) void cancelDirSizeScan(job).catch(() => {});
    },
    [],
  );

  const navigate = useCallback(
    (path: string) => {
      setSelected(new Set());
      setQuery('');
      setRenderLimit(500);
      void load(path);
    },
    [load],
  );

  const breadcrumbs = useMemo(() => {
    if (currentPath === '/') return [{ label: '/', path: '/' }];
    const parts = currentPath.split('/').filter(Boolean);
    const crumbs = [{ label: '/', path: '/' }];
    let acc = '';
    for (const p of parts) {
      acc += `/${p}`;
      crumbs.push({ label: p, path: acc });
    }
    return crumbs;
  }, [currentPath]);

  const filtered = useMemo(() => {
    let list = entries;
    if (!showHidden) list = list.filter((e) => !e.name.startsWith('.'));
    const q = query.trim().toLowerCase();
    if (q) list = list.filter((e) => e.name.toLowerCase().includes(q));
    return [...list].sort((a, b) => {
      if (a.is_dir !== b.is_dir) return a.is_dir ? -1 : 1;
      let va: string | number = a[sortKey];
      let vb: string | number = b[sortKey];
      if (sortKey === 'name') {
        va = a.name.toLowerCase();
        vb = b.name.toLowerCase();
      } else if (sortKey === 'size') {
        // 文件夹没有扫描结果时退回 inode size，扫描后按递归大小排序
        va = a.is_dir ? (dirSizes[a.path]?.size ?? a.size) : a.size;
        vb = b.is_dir ? (dirSizes[b.path]?.size ?? b.size) : b.size;
      }
      if (va < vb) return sortDir === 'asc' ? -1 : 1;
      if (va > vb) return sortDir === 'asc' ? 1 : -1;
      return 0;
    });
  }, [entries, showHidden, query, sortKey, sortDir, dirSizes]);

  const rendered = useMemo(() => filtered.slice(0, renderLimit), [filtered, renderLimit]);

  const selectedEntries = useMemo(
    () => entries.filter((e) => selected.has(e.path)),
    [entries, selected],
  );
  const selectedFiles = selectedEntries.filter((e) => !e.is_dir);
  const openPaths = useMemo(() => new Set(tabs.map((tab) => tab.path)), [tabs]);

  const toggleSort = (key: SortKey) => {
    if (sortKey === key) setSortDir((d) => (d === 'asc' ? 'desc' : 'asc'));
    else {
      setSortKey(key);
      setSortDir(key === 'name' ? 'asc' : 'desc');
    }
  };

  const toggleCheck = useCallback((path: string) => {
    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(path)) next.delete(path);
      else next.add(path);
      return next;
    });
  }, []);

  const toggleSelectAll = () => {
    if (filtered.length > 0 && filtered.every((e) => selected.has(e.path))) {
      setSelected(new Set());
    } else {
      setSelected(new Set(filtered.map((e) => e.path)));
    }
  };

  const selectRange = (entry: FileEntry) => {
    const index = filtered.findIndex((e) => e.path === entry.path);
    const anchor = lastIndexRef.current;
    if (index < 0 || anchor == null) return;
    const [a, b] = anchor < index ? [anchor, index] : [index, anchor];
    setSelected((prev) => {
      const next = new Set(prev);
      filtered.slice(a, b + 1).forEach((e) => next.add(e.path));
      return next;
    });
  };

  const openExtractModalFor = (entry: FileEntry) => {
    const base = entry.name.replace(/\.(zip|7z|rar|tar|gz|tgz|bz2|xz)$/i, '');
    setExtractTarget(entry);
    setExtractDest(currentPath === '/' ? `/${base}` : `${currentPath}/${base}`);
    setExtractOverwrite(false);
    setExtractOpen(true);
  };

  const markTabDirty = useCallback((path: string, dirty: boolean) => {
    setTabs((prev) => {
      let changed = false;
      const next = prev.map((tab) => {
        if (tab.path !== path || tab.dirty === dirty) return tab;
        changed = true;
        return { ...tab, dirty };
      });
      return changed ? next : prev;
    });
  }, []);

  const openPreview = useCallback(
    (entry: FileEntry) => {
      const exists = tabs.some((tab) => tab.path === entry.path);
      if (!exists && tabs.length >= MAX_OPEN_TABS) {
        setError(`最多同时打开 ${MAX_OPEN_TABS} 个文件，请先关闭一些标签页`);
        return;
      }
      setTabs((prev) => {
        if (prev.some((tab) => tab.path === entry.path)) {
          return prev.map((tab) => (tab.path === entry.path ? { ...tab, entry } : tab));
        }
        return [...prev, { path: entry.path, entry, dirty: false }];
      });
      setActiveTabPath(entry.path);
      setMobileView('pane');
    },
    [tabs],
  );

  const closeTab = useCallback(
    (path: string, force = false) => {
      const tab = tabs.find((t) => t.path === path);
      if (!tab) return;
      if (
        !force &&
        tab.dirty &&
        !window.confirm(`「${tab.entry.name}」有未保存的修改，确定关闭？`)
      ) {
        return;
      }
      const index = tabs.findIndex((t) => t.path === path);
      const next = tabs.filter((t) => t.path !== path);
      setTabs(next);
      if (activeTabPath === path) {
        setActiveTabPath(next[Math.min(index, next.length - 1)]?.path ?? null);
      }
      if (next.length === 0) setMobileView('list');
    },
    [tabs, activeTabPath],
  );

  const closeAllTabs = () => {
    const dirtyCount = tabs.filter((t) => t.dirty).length;
    if (dirtyCount > 0 && !window.confirm(`有 ${dirtyCount} 个文件未保存，确定全部关闭？`)) {
      return;
    }
    setTabs([]);
    setActiveTabPath(null);
    setMobileView('list');
  };

  // 删除/移动目录后，关闭路径已失效的标签（目录会连带其下所有文件）
  const closeTabsUnder = (paths: string[]) => {
    if (paths.length === 0) return;
    const affected = (p: string) => paths.some((root) => p === root || p.startsWith(`${root}/`));
    const index = activeTabPath ? tabs.findIndex((t) => t.path === activeTabPath) : -1;
    const next = tabs.filter((tab) => !affected(tab.path));
    if (next.length === tabs.length) return;
    setTabs(next);
    if (activeTabPath && affected(activeTabPath)) {
      setActiveTabPath(next[Math.min(Math.max(index, 0), next.length - 1)]?.path ?? null);
    }
    if (next.length === 0) setMobileView('list');
  };

  // 重命名已打开的文件：标签跟随新路径，面板会重新加载文件
  const remapTabPath = (oldPath: string, newPath: string, name: string) => {
    setTabs((prev) =>
      prev.map((tab) =>
        tab.path === oldPath
          ? { ...tab, path: newPath, entry: { ...tab.entry, path: newPath, name }, dirty: false }
          : tab,
      ),
    );
    setActiveTabPath((current) => (current === oldPath ? newPath : current));
  };

  const openEntry = (entry: FileEntry) => {
    lastIndexRef.current = filtered.findIndex((e) => e.path === entry.path);
    if (entry.is_dir) {
      navigate(entry.path);
      return;
    }
    // 文件在右侧标签页打开；压缩包/二进制在预览面板里给出解压/下载入口
    openPreview(entry);
  };

  const handleTap = (entry: FileEntry, e: MouseEvent | PointerEvent) => {
    if (e.shiftKey && !entry.is_dir && !isCoarsePointer()) {
      selectRange(entry);
      return;
    }
    lastIndexRef.current = filtered.findIndex((e) => e.path === entry.path);
    if (entry.is_dir) {
      navigate(entry.path);
      return;
    }
    if (isCoarsePointer()) {
      openEntry(entry);
      return;
    }
    toggleCheck(entry.path);
  };

  const press = usePressHandlers(
    handleTap,
    (entry) => {
      toggleCheck(entry.path);
    },
    (entry) => {
      if (!isCoarsePointer()) openEntry(entry);
    },
  );

  // 网格卡片：单击/双击都直接打开，勾选用左上角 checkbox 或长按
  const gridPress = usePressHandlers(
    (entry) => {
      openEntry(entry);
    },
    (entry) => {
      toggleCheck(entry.path);
    },
    (entry) => {
      openEntry(entry);
    },
  );

  const handlePaste = async () => {
    if (!clipboard || clipboard.entries.length === 0) return;
    const { entries: items, mode } = clipboard;
    setLoading(true);
    setError(null);
    const failures: string[] = [];
    const moved: string[] = [];
    for (const entry of items) {
      if (entry.is_dir && mode === 'copy') {
        failures.push(`${entry.name}: 暂不支持复制目录`);
        continue;
      }
      const same = joinPath(currentPath, entry.name);
      if (mode === 'cut' && entry.path === same) continue;
      let dest = same;
      if (mode === 'copy' && entry.path === same) {
        const dot = entry.name.lastIndexOf('.');
        dest =
          dot > 0
            ? joinPath(currentPath, `${entry.name.slice(0, dot)}_copy${entry.name.slice(dot)}`)
            : joinPath(currentPath, `${entry.name}_copy`);
      }
      try {
        if (mode === 'cut') {
          await moveFile(entry.path, dest);
          moved.push(entry.path);
        } else {
          await copyFile(entry.path, dest);
        }
      } catch (e) {
        failures.push(`${entry.name}: ${errorMessage(e, '操作失败')}`);
      }
    }
    setClipboard(null);
    await load(currentPath, { silent: true });
    setLoading(false);
    closeTabsUnder(moved);
    if (failures.length) setError(failures.slice(0, 3).join('；'));
  };

  const openDeleteFor = (targets: FileEntry[]) => {
    if (targets.length === 0) return;
    setDeleteTargets(targets);
    setDeleteRecursive(targets.some((t) => t.is_dir));
    setDeleteOpen(true);
  };

  const handleDelete = async () => {
    if (deleteTargets.length === 0) return;
    const failures: string[] = [];
    const deleted: string[] = [];
    for (const target of deleteTargets) {
      try {
        await deleteFile(target.path, deleteRecursive);
        deleted.push(target.path);
        if (clipboard?.entries.some((e) => e.path === target.path)) setClipboard(null);
      } catch (e) {
        failures.push(`${target.name}: ${errorMessage(e, '删除失败')}`);
      }
    }
    setDeleteOpen(false);
    setDeleteTargets([]);
    await load(currentPath, { silent: true });
    closeTabsUnder(deleted);
    if (failures.length) setError(failures.slice(0, 3).join('；'));
  };

  const openRename = (entry: FileEntry) => {
    setRenameTarget(entry);
    setRenameName(entry.name);
  };

  const handleRename = async () => {
    if (!renameTarget) return;
    const name = renameName.trim();
    if (!name) {
      setError('名称不能为空');
      return;
    }
    if (name.includes('/')) {
      setError('名称不能包含 /');
      return;
    }
    const oldPath = renameTarget.path;
    const openTab = tabs.find((tab) => tab.path === oldPath);
    if (
      openTab?.dirty &&
      !window.confirm('该文件有未保存的修改，重命名后将重新载入文件，确定继续？')
    ) {
      return;
    }
    const newPath = joinPath(currentPath, name);
    try {
      await renameFile(oldPath, newPath);
      remapTabPath(oldPath, newPath, name);
      setRenameTarget(null);
      await load(currentPath, { silent: true });
    } catch (e) {
      setError(errorMessage(e, '重命名失败'));
    }
  };

  const handleNewFile = async () => {
    const name = newFileName.trim();
    if (!name) return;
    if (name.includes('/')) {
      setError('名称不能包含 /');
      return;
    }
    try {
      await writeFile(joinPath(currentPath, name), '', true);
      setNewFileOpen(false);
      setNewFileName('');
      await load(currentPath, { silent: true });
    } catch (e) {
      setError(errorMessage(e, '创建文件失败'));
    }
  };

  const handleMkdir = async () => {
    const name = mkdirName.trim();
    if (!name) return;
    if (name.includes('/')) {
      setError('名称不能包含 /');
      return;
    }
    try {
      await mkdir(joinPath(currentPath, name));
      setMkdirOpen(false);
      setMkdirName('');
      await load(currentPath, { silent: true });
    } catch (e) {
      setError(errorMessage(e, '创建文件夹失败'));
    }
  };

  const openCompressFor = (paths: string[]) => {
    if (paths.length === 0) return;
    setCompressPaths(paths);
    setCompressFormat('zip');
    setCompressOutput(defaultCompressOutput(paths, currentPath, 'zip'));
    setCompressOpen(true);
  };

  const handleCompress = async () => {
    if (compressPaths.length === 0 || !compressOutput.trim()) return;
    setLoading(true);
    setError(null);
    try {
      await compressFiles(compressPaths, compressOutput.trim(), compressFormat);
      setCompressOpen(false);
      setSelected(new Set());
      await load(currentPath, { silent: true });
    } catch (e) {
      setError(errorMessage(e, '压缩失败'));
    } finally {
      setLoading(false);
    }
  };

  const handleExtract = async () => {
    if (!extractTarget || !extractDest.trim()) return;
    setLoading(true);
    setError(null);
    try {
      await extractFiles(extractTarget.path, extractDest.trim(), extractOverwrite);
      setExtractOpen(false);
      setExtractTarget(null);
      await load(currentPath, { silent: true });
    } catch (e) {
      setError(errorMessage(e, '解压失败'));
    } finally {
      setLoading(false);
    }
  };

  const handleUpload = async (files: FileList | File[]) => {
    const list = Array.from(files);
    if (list.length === 0) return;
    const total = list.reduce((sum, f) => sum + f.size, 0);
    if (total > MAX_UPLOAD) {
      setError(`单次上传不能超过 ${formatSize(MAX_UPLOAD)}`);
      return;
    }
    const label = list.length === 1 ? list[0].name : `${list.length} 个文件`;
    setUploadState({ percent: 0, label });
    setError(null);
    try {
      await uploadFiles(currentPath, list, (percent) => setUploadState({ percent, label }));
      await load(currentPath, { silent: true });
    } catch (e) {
      setError(errorMessage(e, '上传失败'));
    } finally {
      setUploadState(null);
    }
  };

  const downloadSelected = () => {
    if (selectedFiles.length === 0) return;
    if (selectedFiles.length > 10) {
      setError(`一次最多下载 10 个文件（当前 ${selectedFiles.length} 个），建议先压缩`);
      return;
    }
    selectedFiles.forEach((entry) => triggerDownload(entry.path, entry.name));
  };

  const copySelection = (mode: 'copy' | 'cut') => {
    if (selectedEntries.length === 0) return;
    setClipboard({ mode, entries: selectedEntries });
    setSelected(new Set());
  };

  const dirSizeText = (entry: FileEntry) => {
    const info = dirSizes[entry.path];
    return info ? formatSize(info.size) : null;
  };

  const startSizeScan = async (paths: string[]) => {
    if (scanJob) {
      setError('正在扫描，请先取消当前扫描');
      return;
    }
    if (paths.length === 0) {
      setError('当前目录没有可扫描的子文件夹');
      return;
    }
    setError(null);
    try {
      const res = await startDirSizeScan(currentPath, paths);
      setScanStatus(null);
      setScanJob(res.job);
    } catch (e) {
      setError(errorMessage(e, '启动扫描失败'));
    }
  };

  const scanAll = () => {
    const paths = entries.filter((e) => e.is_dir && !e.is_symlink).map((e) => e.path);
    void startSizeScan(paths);
  };

  const scanOne = (entry: FileEntry) => {
    if (entry.is_symlink) {
      setError('符号链接目录不支持扫描');
      return;
    }
    void startSizeScan([entry.path]);
  };

  const cancelScan = async () => {
    if (!scanJob) return;
    try {
      await cancelDirSizeScan(scanJob);
    } catch {
      // ignore
    }
    setScanJob(null);
    setScanStatus(null);
  };

  const sheetActions = (entry: FileEntry) => {
    const close = () => setSheetEntry(null);
    const info = dirSizes[entry.path];
    return (
      <div className="dm-modal-backdrop" onClick={close}>
        <div
          className="dm-modal"
          role="dialog"
          aria-modal="true"
          aria-label={entry.name}
          onClick={(e) => e.stopPropagation()}
        >
          <div className="dm-modal__grip" aria-hidden="true" />
          <div className="p-4">
            <div className="flex items-center gap-3 border-b border-default-200 px-1 pb-3">
              <span className="dm-inset flex h-10 w-10 shrink-0 items-center justify-center">
                <FileTypeIcon entry={entry} className="h-5 w-5 shrink-0" />
              </span>
              <div className="min-w-0 flex-1">
                <div className="truncate text-[15px] font-semibold">{entry.name}</div>
                <div className="mt-0.5 truncate text-[11px] text-muted">
                  {entry.is_dir
                    ? info
                      ? `${formatSize(info.size)} · ${info.files} 个文件 · ${info.dirs} 个目录`
                      : '文件夹'
                    : formatSize(entry.size)}{' '}
                  · {formatTime(entry.modified)}
                </div>
              </div>
              <button
                type="button"
                aria-label="关闭"
                onClick={close}
                className="dm-fm-iconbtn inline-flex h-9 w-9 shrink-0 items-center justify-center rounded-lg text-foreground/60 hover:bg-default-100 hover:text-foreground"
              >
                <RiCloseLine className="h-4 w-4" aria-hidden />
              </button>
            </div>
            <div className="grid grid-cols-2 gap-1 pt-2 text-sm">
              {entry.is_dir && !entry.is_symlink && (
                <SheetBtn
                  icon={<RiFileSearchLine className="h-4 w-4" />}
                  label={info ? '重新计算大小' : '计算大小'}
                  disabled={scanJob !== null}
                  onClick={() => {
                    close();
                    scanOne(entry);
                  }}
                />
              )}
              {!entry.is_dir && isPreviewable(entry.name) && (
                <SheetBtn
                  icon={<RiEyeLine className="h-4 w-4" />}
                  label="预览"
                  onClick={() => {
                    close();
                    openEntry(entry);
                  }}
                />
              )}
              {!entry.is_dir && (
                <SheetBtn
                  icon={<RiDownloadLine className="h-4 w-4" />}
                  label="下载"
                  onClick={() => {
                    close();
                    triggerDownload(entry.path, entry.name);
                  }}
                />
              )}
              <SheetBtn
                icon={<RiPencilLine className="h-4 w-4" />}
                label="重命名"
                onClick={() => {
                  close();
                  openRename(entry);
                }}
              />
              <SheetBtn
                icon={<RiFileCopyLine className="h-4 w-4" />}
                label="复制"
                onClick={() => {
                  close();
                  setClipboard({ mode: 'copy', entries: [entry] });
                }}
              />
              <SheetBtn
                icon={<RiScissorsCutLine className="h-4 w-4" />}
                label="剪切"
                onClick={() => {
                  close();
                  setClipboard({ mode: 'cut', entries: [entry] });
                }}
              />
              {!entry.is_dir && isArchiveFile(entry.name) ? (
                <SheetBtn
                  icon={<RiInboxUnarchiveLine className="h-4 w-4" />}
                  label="解压"
                  onClick={() => {
                    close();
                    openExtractModalFor(entry);
                  }}
                />
              ) : (
                <SheetBtn
                  icon={<RiFileZipLine className="h-4 w-4" />}
                  label="压缩"
                  onClick={() => {
                    close();
                    openCompressFor([entry.path]);
                  }}
                />
              )}
              <SheetBtn
                danger
                icon={<RiDeleteBinLine className="h-4 w-4" />}
                label="删除"
                onClick={() => {
                  close();
                  openDeleteFor([entry]);
                }}
              />
            </div>
            <div className="mt-2 grid grid-cols-2 gap-1 border-t border-default-200 px-1 pt-2.5 font-mono text-[10.5px] text-muted">
              <span>权限 {entry.mode}</span>
              <span>
                属主 {entry.owner}:{entry.group}
              </span>
              <span className="col-span-2 truncate">{entry.path}</span>
            </div>
          </div>
        </div>
      </div>
    );
  };

  const uploadBanner = uploadState && (
    <div
      className="flex shrink-0 items-center gap-2 border-b border-accent/20 bg-accent/5 px-3 py-2 text-xs text-foreground/75"
      role="status"
      aria-live="polite"
    >
      <RiUpload2Line className="h-4 w-4 shrink-0 text-accent" aria-hidden />
      <span className="truncate">{uploadState.label}</span>
      <div className="h-1.5 min-w-16 flex-1 overflow-hidden rounded-full bg-default-200">
        <div
          className="h-full rounded-full bg-accent transition-[width] duration-300 ease-out"
          style={{ width: `${uploadState.percent}%` }}
        />
      </div>
      <span className="w-9 text-right font-mono text-[11px] tabular-nums">
        {uploadState.percent}%
      </span>
    </div>
  );

  const gridItem = (entry: FileEntry) => {
    const thumbable = isThumbableImage(entry.name);
    const imageLike = isImageFile(entry.name);
    const failed = thumbFailed.has(entry.path);
    const src =
      !failed && thumbable
        ? thumbUrl(entry.path, 240, entry.modified)
        : !failed && imageLike
          ? previewUrl(entry.path)
          : null;
    return (
      <div
        key={entry.path}
        className={`group relative flex cursor-pointer flex-col rounded-xl border p-2 transition-[border-color,background-color,transform] duration-200 active:scale-[0.985] ${
          selected.has(entry.path)
            ? 'border-accent bg-accent/10'
            : entry.path === currentTabPath
              ? 'border-accent/70 bg-accent/[0.06] hover:bg-accent/10'
              : openPaths.has(entry.path)
                ? 'border-accent/40 bg-accent/[0.04] hover:bg-accent/10'
                : 'border-default-200 hover:border-accent/35 hover:bg-default-100/60'
        }`}
        onPointerDown={(e) => gridPress.onPointerDown(entry, e)}
        onPointerUp={gridPress.onPointerUp}
        onPointerLeave={gridPress.onPointerLeave}
        onPointerCancel={gridPress.onPointerCancel}
        onClick={(e) => gridPress.onClick(entry, e)}
        onDoubleClick={() => gridPress.onDoubleClick(entry)}
      >
        <div className="relative flex aspect-square items-center justify-center overflow-hidden rounded-lg bg-default-100/70">
          {src ? (
            <img
              src={src}
              alt={entry.name}
              width={240}
              height={240}
              loading="lazy"
              draggable={false}
              className="h-full w-full object-cover"
              onError={() => setThumbFailed((prev) => new Set(prev).add(entry.path))}
            />
          ) : (
            <FileTypeIcon entry={entry} className="h-9 w-9" />
          )}
          <input
            type="checkbox"
            checked={selected.has(entry.path)}
            onChange={() => toggleCheck(entry.path)}
            aria-label={`选择 ${entry.name}`}
            className="absolute left-2 top-2 z-10 h-[18px] w-[18px] rounded accent-[var(--accent)] [filter:drop-shadow(0_1px_2px_rgba(0,0,0,0.45))]"
          />
          <button
            type="button"
            aria-label={`更多操作 ${entry.name}`}
            onClick={(e) => {
              e.stopPropagation();
              setSheetEntry(entry);
            }}
            className="absolute right-2 top-2 z-10 flex h-8 w-8 items-center justify-center rounded-lg bg-black/45 text-white backdrop-blur-sm transition-[opacity,transform] active:scale-90 sm:opacity-0 sm:group-hover:opacity-100 sm:focus-visible:opacity-100"
          >
            <RiMore2Line className="h-4 w-4" aria-hidden />
          </button>
        </div>
        <div className="mt-2 truncate px-0.5 text-[12px] font-medium" title={entry.name}>
          {entry.name}
        </div>
        <div className="truncate px-0.5 text-[11px] text-muted">
          {entry.is_dir
            ? (dirSizeText(entry) ?? (scanStatus?.current === entry.path ? '扫描中…' : '文件夹'))
            : formatSize(entry.size)}
        </div>
      </div>
    );
  };

  const compact = tabs.length > 0;
  const currentTabPath = activeTabPath ?? tabs[0]?.path ?? null;

  // 打开/切换标签时把当前标签滚进可视区域
  useEffect(() => {
    const container = tabsBarRef.current;
    if (!container) return;
    const active = container.querySelector<HTMLElement>('[data-active-tab="true"]');
    active?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  }, [currentTabPath, tabs.length]);

  return (
    <div className={`flex min-h-0 gap-2 md:gap-3 ${fullPage ? 'h-full flex-1' : 'h-[420px]'}`}>
      <Card
        className={`dm-split-list flex min-h-0 w-full flex-col overflow-hidden ${
          compact && mobileView === 'pane' ? 'hidden lg:flex' : 'flex'
        } ${compact ? 'lg:w-[360px] lg:shrink-0' : ''}`}
      >
        {/* 工具栏 */}
        <div className="flex shrink-0 flex-wrap items-center gap-0.5 border-b border-default-200 px-1.5 py-1 sm:gap-1 sm:px-3 sm:py-1.5">
          <span
            className={`mr-1 hidden items-center gap-1.5 text-[13px] font-semibold text-foreground/85 ${
              compact ? 'lg:hidden xl:flex' : 'md:flex'
            }`}
          >
            <RiFolderLine className="h-4 w-4 text-accent" aria-hidden />
            文件管理
          </span>
          <Button
            size="sm"
            variant="ghost"
            isDisabled={parent === null}
            aria-label="上级目录"
            onPress={() => navigate(parent ?? '/')}
          >
            <RiArrowUpLine className="h-4 w-4" aria-hidden />{' '}
            <span className={compact ? 'hidden' : 'hidden sm:inline'}>上级</span>
          </Button>
          <Button
            size="sm"
            variant="ghost"
            aria-label="刷新"
            onPress={() => load(currentPath)}
            isDisabled={loading}
          >
            <RiRefreshLine className="h-4 w-4" aria-hidden />{' '}
            <span className={compact ? 'hidden' : 'hidden sm:inline'}>刷新</span>
          </Button>
          <Button
            size="sm"
            variant="ghost"
            aria-label="新建"
            onPress={() => setCreateMenuOpen(true)}
          >
            <RiAddLine className="h-4 w-4" aria-hidden />{' '}
            <span className={compact ? 'hidden' : 'hidden sm:inline'}>新建</span>
          </Button>
          <Button
            size="sm"
            variant="ghost"
            aria-label="上传文件"
            onPress={() => fileInputRef.current?.click()}
          >
            <RiUpload2Line className="h-4 w-4" aria-hidden />{' '}
            <span className={compact ? 'hidden' : 'hidden sm:inline'}>上传</span>
          </Button>
          <Button
            size="sm"
            variant="ghost"
            aria-label="扫描当前目录下所有文件夹大小"
            onPress={scanAll}
            isDisabled={scanJob !== null}
            className="hidden md:inline-flex"
          >
            <RiFileSearchLine className="h-4 w-4" aria-hidden />{' '}
            <span className={compact ? 'hidden' : 'hidden sm:inline'}>扫描大小</span>
          </Button>
          {clipboard && (
            <Button size="sm" variant="secondary" onPress={handlePaste} aria-label="粘贴">
              <RiClipboardLine className="h-4 w-4" aria-hidden />{' '}
              <span className={compact ? 'hidden' : 'hidden sm:inline'}>
                粘贴
                {clipboard.entries.length > 1 ? ` (${clipboard.entries.length})` : ''}
              </span>
            </Button>
          )}
          <Button
            size="sm"
            variant="ghost"
            isIconOnly
            aria-label="更多文件操作"
            className="md:hidden"
            onPress={() => setMobileMoreOpen(true)}
          >
            <RiMore2Line className="h-4 w-4" aria-hidden />
          </Button>
          <input
            ref={fileInputRef}
            type="file"
            multiple
            className="hidden"
            onChange={(e) => {
              if (e.target.files) void handleUpload(e.target.files);
              e.target.value = '';
            }}
          />

          <div className="ml-auto hidden flex-wrap items-center gap-1.5 md:flex">
            <div className="relative w-40 lg:w-48">
              <RiSearchLine
                className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-foreground/50"
                aria-hidden
              />
              <input
                className="dm-input dm-search-input w-full"
                placeholder="搜索当前目录…"
                aria-label="搜索当前目录"
                value={query}
                onChange={(e) => {
                  setQuery(e.target.value);
                  setRenderLimit(500);
                }}
              />
            </div>
            <div className="dm-seg" role="group" aria-label="视图切换">
              <button
                type="button"
                className="dm-seg__btn"
                aria-label="列表视图"
                aria-pressed={view === 'list'}
                onClick={() => setView('list')}
              >
                <RiListUnordered className="h-3.5 w-3.5" aria-hidden />
              </button>
              <button
                type="button"
                className="dm-seg__btn"
                aria-label="网格视图"
                aria-pressed={view === 'grid'}
                onClick={() => setView('grid')}
              >
                <RiGridLine className="h-3.5 w-3.5" aria-hidden />
              </button>
            </div>
            <Switch size="sm" isSelected={showHidden} onChange={setShowHidden}>
              <Switch.Control>
                <Switch.Thumb />
              </Switch.Control>
              <Switch.Content>
                <span className="text-[11px] whitespace-nowrap">隐藏文件</span>
              </Switch.Content>
            </Switch>
          </div>
        </div>

        {/* 手机端第二行：搜索 / 视图 / 隐藏文件 */}
        <div className="flex shrink-0 items-center gap-1.5 border-b border-default-200 px-1.5 py-1 md:hidden">
          <div className="relative min-w-0 flex-1">
            <RiSearchLine
              className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-foreground/50"
              aria-hidden
            />
            <input
              className="dm-input dm-search-input w-full min-w-0"
              placeholder="搜索当前目录…"
              aria-label="搜索当前目录"
              value={query}
              onChange={(e) => {
                setQuery(e.target.value);
                setRenderLimit(500);
              }}
            />
          </div>
          <div className="dm-seg shrink-0" role="group" aria-label="视图切换">
            <button
              type="button"
              className="dm-seg__btn"
              aria-label="列表视图"
              aria-pressed={view === 'list'}
              onClick={() => setView('list')}
            >
              <RiListUnordered className="h-4 w-4" aria-hidden />
            </button>
            <button
              type="button"
              className="dm-seg__btn"
              aria-label="网格视图"
              aria-pressed={view === 'grid'}
              onClick={() => setView('grid')}
            >
              <RiGridLine className="h-4 w-4" aria-hidden />
            </button>
          </div>
          <button
            type="button"
            aria-label={showHidden ? '隐藏隐藏文件' : '显示隐藏文件'}
            aria-pressed={showHidden}
            onClick={() => setShowHidden((v) => !v)}
            className={`dm-fm-iconbtn inline-flex h-10 w-10 shrink-0 items-center justify-center rounded-lg border transition-colors ${
              showHidden
                ? 'border-accent/45 bg-accent/10 text-accent'
                : 'border-default-200 text-foreground/65'
            }`}
          >
            {showHidden ? (
              <RiEyeOffLine className="h-4 w-4" aria-hidden />
            ) : (
              <RiEyeLine className="h-4 w-4" aria-hidden />
            )}
          </button>
        </div>

        {scanStatus?.state === 'running' && scanJob && (
          <div
            className="flex shrink-0 flex-wrap items-center gap-2 border-b border-accent/20 bg-accent/10 px-3 py-2 text-[11.5px] text-accent"
            role="status"
            aria-live="polite"
          >
            <RiLoader4Line className="h-4 w-4 shrink-0 animate-spin" aria-hidden />
            <span className="min-w-0 flex-1 truncate">
              扫描 {scanStatus.scanned ?? 0}/{scanStatus.total ?? 0} 个文件夹 ·{' '}
              {formatSize(scanStatus.bytes ?? 0)} · {(scanStatus.files ?? 0).toLocaleString()}{' '}
              个文件
              {scanStatus.current ? ` · ${scanStatus.current.split('/').pop()}` : ''}
            </span>
            <div className="hidden h-1.5 w-24 overflow-hidden rounded-full bg-accent/20 sm:block">
              <div
                className="h-full rounded-full bg-accent transition-[width] duration-300 ease-out"
                style={{
                  width: `${
                    scanStatus.total
                      ? Math.min(
                          100,
                          Math.round(((scanStatus.scanned ?? 0) / scanStatus.total) * 100),
                        )
                      : 0
                  }%`,
                }}
              />
            </div>
            <Button size="sm" variant="ghost" onPress={cancelScan}>
              取消
            </Button>
          </div>
        )}

        {uploadBanner}

        {/* 多选操作栏：手机单行横向滑动，不换行挤压列表 */}
        {selected.size > 0 && (
          <div
            className="flex shrink-0 items-center gap-1 overflow-x-auto whitespace-nowrap border-b border-accent/20 bg-accent/10 px-2 py-1.5 text-xs sm:px-3"
            role="toolbar"
            aria-label="多选操作"
          >
            <span className="mr-1 shrink-0 font-semibold text-accent">已选 {selected.size} 项</span>
            <Button size="sm" variant="ghost" onPress={toggleSelectAll}>
              {filtered.every((e) => selected.has(e.path)) ? '取消全选' : '全选'}
            </Button>
            <Button size="sm" variant="ghost" onPress={() => copySelection('copy')}>
              <RiFileCopyLine className="h-4 w-4" aria-hidden /> 复制
            </Button>
            <Button size="sm" variant="ghost" onPress={() => copySelection('cut')}>
              <RiScissorsCutLine className="h-4 w-4" aria-hidden /> 剪切
            </Button>
            <Button size="sm" variant="ghost" onPress={downloadSelected}>
              <RiDownloadLine className="h-4 w-4" aria-hidden /> 下载
            </Button>
            <Button
              size="sm"
              variant="ghost"
              onPress={() => openCompressFor(selectedEntries.map((e) => e.path))}
            >
              <RiFileZipLine className="h-4 w-4" aria-hidden /> 压缩
            </Button>
            <Button
              size="sm"
              variant="ghost"
              className="text-danger"
              onPress={() => openDeleteFor(selectedEntries)}
            >
              <RiDeleteBinLine className="h-4 w-4" aria-hidden /> 删除
            </Button>
            <Button
              size="sm"
              variant="ghost"
              isIconOnly
              aria-label="取消选择"
              onPress={() => setSelected(new Set())}
            >
              <RiCloseLine className="h-4 w-4" aria-hidden />
            </Button>
          </div>
        )}

        {clipboard && (
          <div className="flex shrink-0 items-center gap-2 border-b border-accent/20 bg-accent/10 px-3 py-1.5 text-xs text-accent">
            <RiScissorsCutLine className="h-3.5 w-3.5 shrink-0" />
            <span className="min-w-0 flex-1 truncate">
              已{clipboard.mode === 'cut' ? '剪切' : '复制'} {clipboard.entries.length} 项 —
              进入目标目录后点击「粘贴」
            </span>
            <button
              type="button"
              aria-label="取消剪贴板"
              onClick={() => setClipboard(null)}
              className="shrink-0 rounded-lg p-1.5 hover:bg-accent/10"
            >
              <RiCloseLine className="h-4 w-4" aria-hidden />
            </button>
          </div>
        )}

        <PathAddressBar
          path={currentPath}
          onNavigate={navigate}
          breadcrumbs={breadcrumbs}
          compact={compact}
        />

        {error && (
          <div
            className="flex shrink-0 items-center justify-between gap-2 border-b border-danger/20 bg-danger/10 px-3 py-2 text-xs text-danger"
            role="alert"
          >
            <span className="min-w-0 flex-1 break-words">{error}</span>
            <button
              type="button"
              aria-label="关闭错误"
              onClick={() => setError(null)}
              className="shrink-0 rounded-lg p-1.5 hover:bg-danger/10"
            >
              <RiCloseLine className="h-4 w-4" aria-hidden />
            </button>
          </div>
        )}

        {/* 文件区域 */}
        <div
          className={`relative min-h-0 flex-1 overflow-auto overscroll-contain ${
            compact && mobileView === 'list' ? 'pb-14 lg:pb-0' : ''
          } ${dragOver ? 'ring-2 ring-inset ring-accent/40' : ''}`}
          onDragOver={(e) => {
            e.preventDefault();
            setDragOver(true);
          }}
          onDragLeave={() => setDragOver(false)}
          onDrop={(e) => {
            e.preventDefault();
            setDragOver(false);
            if (e.dataTransfer.files.length) void handleUpload(e.dataTransfer.files);
          }}
        >
          {loading && (
            <div className="pointer-events-none absolute inset-x-0 top-0 z-20 h-0.5 animate-pulse bg-accent" />
          )}

          {loading && entries.length === 0 ? (
            <div className="dm-empty h-full" role="status">
              <RiLoader4Line className="h-6 w-6 animate-spin text-accent" aria-hidden />
              正在读取目录…
            </div>
          ) : filtered.length === 0 ? (
            <div className="dm-empty h-full">
              <RiFolderLine className="h-11 w-11 opacity-50" aria-hidden />
              <p className="text-[13px]">{query ? '没有匹配的文件' : '空目录'}</p>
              {!query && (
                <Button size="sm" variant="secondary" onPress={() => fileInputRef.current?.click()}>
                  <RiUpload2Line className="h-4 w-4" aria-hidden /> 上传文件
                </Button>
              )}
            </div>
          ) : view === 'grid' ? (
            <div
              className={`grid gap-2.5 p-2.5 ${
                compact
                  ? 'grid-cols-2'
                  : 'grid-cols-2 min-[360px]:grid-cols-3 min-[560px]:grid-cols-4 lg:grid-cols-5 xl:grid-cols-6'
              }`}
            >
              {rendered.map(gridItem)}
            </div>
          ) : (
            <table className="w-full text-xs" aria-label="文件列表">
              <thead className="sticky top-0 z-10 dm-table-head">
                <tr className="border-b border-default-200 font-mono text-[11px] text-foreground/65">
                  <th className="w-10 px-2 py-2.5">
                    <input
                      type="checkbox"
                      aria-label="全选"
                      className="h-4 w-4 accent-[var(--accent)]"
                      checked={filtered.length > 0 && filtered.every((e) => selected.has(e.path))}
                      onChange={toggleSelectAll}
                    />
                  </th>
                  <th
                    className="cursor-pointer px-3 py-2.5 text-left font-medium select-none hover:text-foreground"
                    onClick={() => toggleSort('name')}
                  >
                    名称 {sortKey === 'name' ? (sortDir === 'asc' ? '↑' : '↓') : ''}
                  </th>
                  <th
                    className={`${compact ? 'hidden' : 'hidden sm:table-cell'} w-20 cursor-pointer px-2 py-2.5 text-right font-medium select-none hover:text-foreground`}
                    onClick={() => toggleSort('size')}
                  >
                    大小
                  </th>
                  <th
                    className={`${compact ? 'hidden' : 'hidden md:table-cell'} w-24 cursor-pointer px-2 py-2.5 text-left font-medium select-none hover:text-foreground`}
                    onClick={() => toggleSort('mode')}
                  >
                    权限
                  </th>
                  <th
                    className={`${compact ? 'hidden' : 'hidden lg:table-cell'} w-16 px-2 py-2.5 text-left font-medium`}
                  >
                    属主
                  </th>
                  <th
                    className={`${compact ? 'hidden' : 'hidden sm:table-cell'} w-36 cursor-pointer px-2 py-2.5 text-right font-medium select-none hover:text-foreground`}
                    onClick={() => toggleSort('modified')}
                  >
                    修改时间
                  </th>
                  <th
                    className={`sticky right-0 dm-table-head px-2 py-2.5 text-right font-medium ${compact ? 'w-16' : 'w-24'}`}
                  >
                    操作
                  </th>
                </tr>
              </thead>
              <tbody>
                {rendered.map((entry) => (
                  <tr
                    key={entry.path}
                    className={`dm-table-row border-b border-default-200 ${entry.is_dir ? 'cursor-pointer' : ''} ${
                      clipboard?.entries.some((e) => e.path === entry.path)
                        ? 'dm-table-row-selected'
                        : ''
                    } ${selected.has(entry.path) ? 'bg-accent/5' : ''}`}
                    onPointerDown={(e) => press.onPointerDown(entry, e)}
                    onPointerUp={press.onPointerUp}
                    onPointerLeave={press.onPointerLeave}
                    onPointerCancel={press.onPointerCancel}
                    onClick={(e) => press.onClick(entry, e)}
                    onDoubleClick={() => press.onDoubleClick(entry)}
                  >
                    <td className="px-2 py-2">
                      <input
                        type="checkbox"
                        className="h-4 w-4 accent-[var(--accent)]"
                        checked={selected.has(entry.path)}
                        onChange={() => toggleCheck(entry.path)}
                        aria-label={`选择 ${entry.name}`}
                      />
                    </td>
                    <td className="px-3 py-2">
                      <button
                        type="button"
                        onClick={(e) => {
                          e.stopPropagation();
                          openEntry(entry);
                        }}
                        title={entry.is_dir ? `打开 ${entry.name}` : `预览 ${entry.name}`}
                        className={`flex min-w-0 max-w-[55vw] items-center gap-2 text-left text-[12.5px] font-medium transition-colors hover:text-accent sm:text-[13px] ${
                          compact ? 'sm:max-w-[220px]' : 'sm:max-w-[520px]'
                        }`}
                      >
                        <FileTypeIcon entry={entry} className="h-[18px] w-[18px] shrink-0" />
                        <span className="truncate">{entry.name}</span>
                        {openPaths.has(entry.path) && (
                          <span
                            className={`h-1.5 w-1.5 shrink-0 rounded-full ${
                              entry.path === currentTabPath
                                ? 'bg-accent'
                                : 'border border-accent/70'
                            }`}
                            title={
                              entry.path === currentTabPath ? '当前打开的文件' : '已在右侧打开'
                            }
                          />
                        )}
                      </button>
                      <div className={`pl-6 text-[11px] text-muted ${compact ? '' : 'sm:hidden'}`}>
                        {entry.is_dir
                          ? (dirSizeText(entry) ??
                            (scanStatus?.current === entry.path ? '扫描中…' : '文件夹'))
                          : formatSize(entry.size)}{' '}
                        · {formatTime(entry.modified)}
                      </div>
                    </td>
                    <td
                      className={`${compact ? 'hidden' : 'hidden sm:table-cell'} px-2 py-2 text-right font-mono text-[11.5px] text-foreground/80`}
                      title={
                        entry.is_dir && dirSizes[entry.path]
                          ? `${dirSizes[entry.path].files} 个文件 · ${dirSizes[entry.path].dirs} 个目录`
                          : undefined
                      }
                    >
                      {entry.is_dir
                        ? (dirSizeText(entry) ??
                          (scanStatus?.current === entry.path ? '扫描中…' : '-'))
                        : formatSize(entry.size)}
                    </td>
                    <td
                      className={`${compact ? 'hidden' : 'hidden md:table-cell'} px-2 py-2 font-mono text-[11px] text-foreground/70`}
                    >
                      {entry.mode}
                    </td>
                    <td
                      className={`${compact ? 'hidden' : 'hidden lg:table-cell'} px-2 py-2 text-foreground/70`}
                    >
                      {entry.owner}
                    </td>
                    <td
                      className={`${compact ? 'hidden' : 'hidden sm:table-cell'} px-2 py-2 text-right font-mono text-[11px] text-foreground/70`}
                    >
                      {formatTime(entry.modified)}
                    </td>
                    <td className="sticky right-0 bg-content1 px-1 py-1">
                      <div className="flex items-center justify-end gap-0.5">
                        {!compact && !entry.is_dir && isPreviewable(entry.name) && (
                          <IconBtn
                            label="预览"
                            className="hidden sm:inline-flex"
                            onClick={() => openPreview(entry)}
                          >
                            <RiEyeLine className="h-4 w-4" aria-hidden />
                          </IconBtn>
                        )}
                        {!entry.is_dir && (
                          <IconBtn
                            label="下载"
                            onClick={() => triggerDownload(entry.path, entry.name)}
                          >
                            <RiDownloadLine className="h-4 w-4" aria-hidden />
                          </IconBtn>
                        )}
                        <IconBtn label="更多操作" onClick={() => setSheetEntry(entry)}>
                          <RiMore2Line className="h-4 w-4" aria-hidden />
                        </IconBtn>
                      </div>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </div>

        {/* 底部状态 */}
        <div className="flex shrink-0 items-center justify-between gap-2 border-t border-default-200 px-3 py-1.5 font-mono text-[10.5px] text-muted">
          <span>
            {rendered.length < filtered.length
              ? `显示 ${rendered.length} / ${filtered.length} 项`
              : `${filtered.length} 项`}
            {selected.size > 0 ? ` · 已选 ${selected.size}` : ''}
          </span>
          {rendered.length < filtered.length ? (
            <button
              type="button"
              className="flex min-h-7 items-center gap-1 rounded-md px-1.5 hover:bg-default-100 hover:text-foreground"
              onClick={() => setRenderLimit((n) => n + 500)}
            >
              <RiArrowDownSLine className="h-3.5 w-3.5" aria-hidden /> 加载更多
            </button>
          ) : (
            <button
              type="button"
              className="flex min-h-7 items-center gap-1 rounded-md px-1.5 hover:bg-default-100 hover:text-foreground"
              onClick={() => void load(currentPath, { silent: true })}
            >
              <RiRefreshLine className="h-3.5 w-3.5" aria-hidden /> 刷新
            </button>
          )}
        </div>

        {/* 弹窗 */}
        {createMenuOpen && (
          <div className="dm-modal-backdrop" onClick={() => setCreateMenuOpen(false)}>
            <div
              className="dm-modal"
              role="dialog"
              aria-modal="true"
              aria-label="新建"
              onClick={(e) => e.stopPropagation()}
            >
              <div className="dm-modal__grip" aria-hidden="true" />
              <div className="p-4">
                <div className="flex items-center justify-between border-b border-default-200 pb-2.5">
                  <h3 className="text-[15px] font-semibold">新建</h3>
                  <button
                    type="button"
                    aria-label="关闭"
                    onClick={() => setCreateMenuOpen(false)}
                    className="dm-fm-iconbtn inline-flex h-9 w-9 items-center justify-center rounded-lg text-foreground/60 hover:bg-default-100 hover:text-foreground"
                  >
                    <RiCloseLine className="h-4 w-4" aria-hidden />
                  </button>
                </div>
                <div className="grid gap-1 pt-2">
                  <SheetBtn
                    icon={<RiFolderAddLine className="h-4 w-4" />}
                    label="新建文件夹"
                    onClick={() => {
                      setCreateMenuOpen(false);
                      setMkdirName('');
                      setMkdirOpen(true);
                    }}
                  />
                  <SheetBtn
                    icon={<RiFileAddLine className="h-4 w-4" />}
                    label="新建文件"
                    onClick={() => {
                      setCreateMenuOpen(false);
                      setNewFileName('');
                      setNewFileOpen(true);
                    }}
                  />
                  <SheetBtn
                    icon={<RiUpload2Line className="h-4 w-4" />}
                    label="上传文件"
                    onClick={() => {
                      setCreateMenuOpen(false);
                      fileInputRef.current?.click();
                    }}
                  />
                </div>
              </div>
            </div>
          </div>
        )}

        {mobileMoreOpen && (
          <div className="dm-modal-backdrop" onClick={() => setMobileMoreOpen(false)}>
            <div
              className="dm-modal"
              role="dialog"
              aria-modal="true"
              aria-label="更多文件操作"
              onClick={(e) => e.stopPropagation()}
            >
              <div className="dm-modal__grip" aria-hidden="true" />
              <div className="p-4">
                <div className="flex items-center justify-between border-b border-default-200 pb-2.5">
                  <h3 className="text-[15px] font-semibold">更多操作</h3>
                  <button
                    type="button"
                    aria-label="关闭"
                    onClick={() => setMobileMoreOpen(false)}
                    className="dm-fm-iconbtn inline-flex h-9 w-9 items-center justify-center rounded-lg text-foreground/60 hover:bg-default-100 hover:text-foreground"
                  >
                    <RiCloseLine className="h-4 w-4" aria-hidden />
                  </button>
                </div>
                <div className="grid gap-1 pt-2">
                  <SheetBtn
                    icon={<RiFileSearchLine className="h-4 w-4" />}
                    label={scanJob ? '正在扫描文件夹大小…' : '扫描文件夹大小'}
                    disabled={scanJob !== null}
                    onClick={() => {
                      setMobileMoreOpen(false);
                      scanAll();
                    }}
                  />
                  <SheetBtn
                    icon={
                      view === 'list' ? (
                        <RiGridLine className="h-4 w-4" />
                      ) : (
                        <RiListUnordered className="h-4 w-4" />
                      )
                    }
                    label={view === 'list' ? '切换为网格视图' : '切换为列表视图'}
                    onClick={() => {
                      setMobileMoreOpen(false);
                      setView(view === 'list' ? 'grid' : 'list');
                    }}
                  />
                  <SheetBtn
                    icon={
                      showHidden ? (
                        <RiEyeOffLine className="h-4 w-4" />
                      ) : (
                        <RiEyeLine className="h-4 w-4" />
                      )
                    }
                    label={showHidden ? '隐藏隐藏文件' : '显示隐藏文件'}
                    onClick={() => {
                      setMobileMoreOpen(false);
                      setShowHidden((v) => !v);
                    }}
                  />
                  <SheetBtn
                    icon={<RiRefreshLine className="h-4 w-4" />}
                    label="刷新当前目录"
                    onClick={() => {
                      setMobileMoreOpen(false);
                      void load(currentPath, { silent: true });
                    }}
                  />
                </div>
              </div>
            </div>
          </div>
        )}

        <SimpleModal
          open={mkdirOpen}
          title="新建文件夹"
          onClose={() => setMkdirOpen(false)}
          onConfirm={handleMkdir}
        >
          <input
            className="dm-input"
            aria-label="文件夹名称"
            autoComplete="off"
            placeholder="文件夹名称，例如 backup"
            value={mkdirName}
            onChange={(e) => setMkdirName(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') void handleMkdir();
            }}
            autoFocus
          />
        </SimpleModal>

        <SimpleModal
          open={newFileOpen}
          title="新建文件"
          onClose={() => setNewFileOpen(false)}
          onConfirm={handleNewFile}
        >
          <input
            className="dm-input"
            aria-label="文件名"
            autoComplete="off"
            placeholder="文件名，例如 notes.txt"
            value={newFileName}
            onChange={(e) => setNewFileName(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') void handleNewFile();
            }}
            autoFocus
          />
        </SimpleModal>

        <SimpleModal
          open={renameTarget !== null}
          title="重命名"
          onClose={() => setRenameTarget(null)}
          onConfirm={handleRename}
        >
          <input
            className="dm-input font-mono"
            aria-label="新文件名"
            autoComplete="off"
            spellCheck={false}
            value={renameName}
            onChange={(e) => setRenameName(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') void handleRename();
            }}
            autoFocus
          />
        </SimpleModal>

        <SimpleModal
          open={deleteOpen}
          title="确认删除"
          onClose={() => setDeleteOpen(false)}
          onConfirm={handleDelete}
          confirmLabel="删除"
          danger
        >
          <p className="text-sm text-foreground/70">
            确定删除{' '}
            {deleteTargets.length === 1 ? (
              <span className="font-mono text-danger">{deleteTargets[0]?.path}</span>
            ) : (
              `选中的 ${deleteTargets.length} 项`
            )}
            ？
          </p>
          {deleteTargets.some((t) => t.is_dir) && (
            <label className="mt-2 flex items-center gap-2 text-xs">
              <input
                type="checkbox"
                checked={deleteRecursive}
                onChange={(e) => setDeleteRecursive(e.target.checked)}
              />
              递归删除目录内容
            </label>
          )}
        </SimpleModal>

        <SimpleModal
          open={compressOpen}
          title="压缩文件"
          onClose={() => setCompressOpen(false)}
          onConfirm={handleCompress}
          confirmLabel="压缩"
        >
          <p className="mb-2 text-xs text-foreground/60">已选 {compressPaths.length} 项</p>
          <div className="mb-3 flex gap-2">
            {(['zip', '7z', 'rar'] as ArchiveFormat[]).map((f) => (
              <button
                key={f}
                type="button"
                onClick={() => {
                  setCompressFormat(f);
                  setCompressOutput(defaultCompressOutput(compressPaths, currentPath, f));
                }}
                className={`rounded-md px-3 py-1.5 text-xs uppercase transition-colors ${
                  compressFormat === f
                    ? 'bg-accent/15 font-medium text-accent'
                    : 'text-foreground/50 hover:bg-default-100'
                }`}
              >
                {f}
              </button>
            ))}
          </div>
          <input
            className="dm-input font-mono"
            aria-label="压缩输出路径"
            autoComplete="off"
            placeholder="输出路径"
            value={compressOutput}
            onChange={(e) => setCompressOutput(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') void handleCompress();
            }}
            autoFocus
          />
          {compressFormat === 'rar' && (
            <p className="mt-2 text-xs text-foreground/50">RAR 压缩需要设备上安装 rar 命令</p>
          )}
        </SimpleModal>

        <SimpleModal
          open={extractOpen}
          title="解压文件"
          onClose={() => setExtractOpen(false)}
          onConfirm={handleExtract}
          confirmLabel="解压"
        >
          <p className="mb-2 truncate font-mono text-xs text-foreground/60">
            {extractTarget?.path}
          </p>
          <input
            className="dm-input mb-2 font-mono"
            aria-label="解压目标目录"
            autoComplete="off"
            placeholder="解压目标目录"
            value={extractDest}
            onChange={(e) => setExtractDest(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') void handleExtract();
            }}
            autoFocus
          />
          <label className="flex items-center gap-2 text-xs">
            <input
              type="checkbox"
              checked={extractOverwrite}
              onChange={(e) => setExtractOverwrite(e.target.checked)}
            />
            覆盖已存在文件
          </label>
        </SimpleModal>

        {sheetEntry && sheetActions(sheetEntry)}
      </Card>

      {tabs.length > 0 && (
        <div
          className={`dm-pane-in min-h-0 min-w-0 flex-1 flex-col overflow-hidden rounded-2xl border border-default-200 bg-content1 shadow-sm ${
            mobileView === 'pane' ? 'flex' : 'hidden'
          } lg:flex`}
        >
          <div className="flex min-h-11 shrink-0 items-stretch gap-1 border-b border-default-200 bg-content2/50 px-1.5">
            <button
              type="button"
              aria-label="返回文件列表"
              title="返回文件列表"
              onClick={() => setMobileView('list')}
              className="dm-fm-iconbtn my-1 flex h-9 w-9 shrink-0 items-center justify-center rounded-lg text-foreground/65 transition-colors hover:bg-default-100 hover:text-foreground lg:hidden"
            >
              <RiArrowLeftLine className="h-4 w-4" aria-hidden />
            </button>
            <div
              ref={tabsBarRef}
              role="tablist"
              aria-label="已打开的文件"
              className="dm-tab-scroll flex min-w-0 flex-1 items-end gap-0.5 overflow-x-auto"
            >
              {tabs.map((tab) => {
                const isActive = tab.path === currentTabPath;
                return (
                  <div
                    key={tab.path}
                    className={`group my-1 flex h-9 max-w-[220px] shrink-0 items-center gap-1 rounded-lg border px-2 text-xs transition-colors ${
                      isActive
                        ? 'border-accent/35 bg-accent/10 text-foreground'
                        : 'border-transparent text-foreground/65 hover:bg-default-100 hover:text-foreground'
                    }`}
                  >
                    <button
                      type="button"
                      role="tab"
                      aria-selected={isActive}
                      data-active-tab={isActive}
                      title={tab.entry.path}
                      onClick={() => setActiveTabPath(tab.path)}
                      className="flex min-w-0 items-center gap-1.5"
                    >
                      <FileTypeIcon entry={tab.entry} className="h-3.5 w-3.5" />
                      <span className="truncate">{tab.entry.name}</span>
                      {tab.dirty && (
                        <span
                          className="h-1.5 w-1.5 shrink-0 rounded-full bg-warning"
                          title="有未保存的修改"
                        />
                      )}
                    </button>
                    <button
                      type="button"
                      aria-label={`关闭 ${tab.entry.name}`}
                      title="关闭"
                      onClick={() => closeTab(tab.path)}
                      className="flex h-7 w-7 shrink-0 items-center justify-center rounded-md text-foreground/55 transition-colors hover:bg-default-200 hover:text-foreground"
                    >
                      <RiCloseLine className="h-3.5 w-3.5" aria-hidden />
                    </button>
                  </div>
                );
              })}
            </div>
            <button
              type="button"
              aria-label="关闭全部标签页"
              title="关闭全部"
              onClick={closeAllTabs}
              className="dm-fm-iconbtn my-1 hidden shrink-0 items-center gap-1 rounded-lg px-2 text-[11px] text-foreground/60 transition-colors hover:bg-default-100 hover:text-foreground sm:flex"
            >
              <RiCloseLine className="h-4 w-4" aria-hidden />
              <span className="hidden sm:inline">全部关闭</span>
            </button>
          </div>

          <div className="relative min-h-0 flex-1">
            {tabs.map((tab, idx) => {
              const isActive = tab.path === currentTabPath;
              return (
                <div
                  key={tab.path}
                  role="tabpanel"
                  aria-label={tab.entry.name}
                  className={`absolute inset-0 flex ${
                    isActive ? 'visible' : 'invisible pointer-events-none'
                  }`}
                  aria-hidden={!isActive}
                  inert={!isActive}
                >
                  <FilePreviewPane
                    entry={tab.entry}
                    active={isActive}
                    position={idx + 1}
                    count={tabs.length}
                    onClose={() => closeTab(tab.path)}
                    onPrev={idx > 0 ? () => setActiveTabPath(tabs[idx - 1].path) : undefined}
                    onNext={
                      idx < tabs.length - 1 ? () => setActiveTabPath(tabs[idx + 1].path) : undefined
                    }
                    onSaved={() => void load(currentPath, { silent: true })}
                    onExtract={openExtractModalFor}
                    onDirtyChange={markTabDirty}
                  />
                </div>
              );
            })}
          </div>
        </div>
      )}

      {tabs.length > 0 && mobileView === 'list' && (
        <button
          type="button"
          onClick={() => setMobileView('pane')}
          className="fixed right-3 z-30 flex items-center gap-1.5 rounded-full bg-accent px-4 py-2.5 text-xs font-semibold text-accent-foreground shadow-lg transition-transform active:scale-95 lg:hidden"
          style={{ bottom: 'calc(var(--dm-tabbar-h) + var(--dm-safe-bottom) + 12px)' }}
        >
          <RiLayoutRightLine className="h-4 w-4" aria-hidden />
          已打开 {tabs.length} 个文件
        </button>
      )}
    </div>
  );
}

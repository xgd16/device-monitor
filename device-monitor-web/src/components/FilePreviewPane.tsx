import { useEffect, useMemo, useRef, useState } from 'react';
import { Button, Chip, Spinner } from '@heroui/react';
import {
  RiArrowLeftLine,
  RiArrowRightLine,
  RiBracesLine,
  RiCloseLine,
  RiCodeLine,
  RiDownloadLine,
  RiEditLine,
  RiErrorWarningLine,
  RiExternalLinkLine,
  RiEyeLine,
  RiFileLine,
  RiFilePdfLine,
  RiFileZipLine,
  RiHtml5Line,
  RiImageLine,
  RiMarkdownLine,
  RiMovieLine,
  RiMusicLine,
  RiRestartLine,
  RiStopLine,
  RiSubtractLine,
  RiAddLine,
  RiTableLine,
} from '@remixicon/react';
import type { FileEntry } from '../types';
import { readFile, writeFile, previewUrl, downloadUrl, errorMessage } from '../api';
import { fileExtension, getPreviewKind, type PreviewKind } from '../utils/filePreview';
import { MarkdownPreview, CodePreview } from './MarkdownPreview';

const FIRST_CHUNK = 256 * 1024;
const NEXT_CHUNK = 512 * 1024;
// 后端单次读取上限 1MB；「全部加载」按上限循环读取
const MAX_CHUNK = 1024 * 1024;
// 超过该体积时先确认，避免在手机浏览器里一次加载上百 MB 文本
const LOAD_ALL_CONFIRM_BYTES = 32 * 1024 * 1024;

function KindIcon({
  kind,
  className = 'w-4 h-4 shrink-0',
}: {
  kind: PreviewKind;
  className?: string;
}) {
  switch (kind) {
    case 'image':
      return <RiImageLine className={className} />;
    case 'video':
      return <RiMovieLine className={className} />;
    case 'audio':
      return <RiMusicLine className={className} />;
    case 'pdf':
      return <RiFilePdfLine className={className} />;
    case 'markdown':
      return <RiMarkdownLine className={className} />;
    case 'csv':
      return <RiTableLine className={className} />;
    case 'json':
      return <RiBracesLine className={className} />;
    case 'html':
      return <RiHtml5Line className={className} />;
    case 'archive':
      return <RiFileZipLine className={className} />;
    case 'text':
      return <RiCodeLine className={className} />;
    default:
      return <RiFileLine className={className} />;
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
  return new Date(ts * 1000).toLocaleString('zh-CN', { hour12: false });
}

function parseDelimited(text: string, delimiter: string, maxRows = 300, maxCols = 30): string[][] {
  const rows: string[][] = [];
  let row: string[] = [];
  let cell = '';
  let quoted = false;
  for (let i = 0; i < text.length; i += 1) {
    const ch = text[i];
    if (quoted) {
      if (ch === '"') {
        if (text[i + 1] === '"') {
          cell += '"';
          i += 1;
        } else {
          quoted = false;
        }
      } else {
        cell += ch;
      }
      continue;
    }
    if (ch === '"') {
      quoted = true;
    } else if (ch === delimiter) {
      row.push(cell);
      cell = '';
      if (row.length >= maxCols) return [...rows, row];
    } else if (ch === '\n' || ch === '\r') {
      if (ch === '\r' && text[i + 1] === '\n') i += 1;
      row.push(cell);
      rows.push(row);
      row = [];
      cell = '';
      if (rows.length >= maxRows) return rows;
    } else {
      cell += ch;
    }
  }
  if (cell.length || row.length) {
    row.push(cell);
    rows.push(row);
  }
  return rows;
}

function CsvPreview({ content, filename }: { content: string; filename: string }) {
  const delimiter = fileExtension(filename) === 'tsv' ? '\t' : ',';
  const rows = useMemo(() => parseDelimited(content, delimiter), [content, delimiter]);
  if (rows.length === 0) return <p className="text-sm text-foreground/50">空文件</p>;
  return (
    <div className="h-full overflow-auto">
      <table className="border-collapse text-xs">
        <tbody>
          {rows.map((row, r) => (
            <tr
              key={r}
              className={r === 0 ? 'bg-default-100/60 font-semibold' : 'hover:bg-default-100/40'}
            >
              <td className="sticky left-0 select-none border border-default-200 bg-content1 px-2 py-1.5 text-right font-mono text-[10px] text-muted">
                {r + 1}
              </td>
              {row.map((cell, c) => (
                <td key={c} className="whitespace-pre-wrap border border-default-200 px-2.5 py-1.5">
                  {cell}
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
      {rows.length >= 300 && <p className="p-3 text-xs text-foreground/40">仅显示前 300 行</p>}
    </div>
  );
}

function JsonPreview({ content }: { content: string }) {
  const { text, parseError } = useMemo(() => {
    try {
      return {
        text: JSON.stringify(JSON.parse(content), null, 2),
        parseError: null as string | null,
      };
    } catch (e) {
      return { text: content, parseError: (e as Error).message };
    }
  }, [content]);
  return (
    <div className="h-full overflow-auto">
      {parseError && (
        <p className="mb-2 flex items-center gap-1 text-xs text-warning">
          <RiErrorWarningLine className="h-3.5 w-3.5" /> JSON 解析失败：{parseError}
        </p>
      )}
      <pre className="whitespace-pre-wrap break-words font-mono text-xs">{text}</pre>
    </div>
  );
}

interface ImageViewerProps {
  url: string;
  name: string;
  onError: () => void;
}

function ImageViewer({ url, name, onError }: ImageViewerProps) {
  const [scale, setScale] = useState(1);
  const [rotation, setRotation] = useState(0);
  const [offset, setOffset] = useState({ x: 0, y: 0 });
  const [dims, setDims] = useState<{ w: number; h: number } | null>(null);
  const [dragging, setDragging] = useState(false);
  const drag = useRef<{ x: number; y: number; ox: number; oy: number } | null>(null);

  const zoom = (delta: number) => {
    setScale((s) => {
      const next = Math.min(6, Math.max(1, s + delta));
      if (next === 1) setOffset({ x: 0, y: 0 });
      return next;
    });
  };

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex shrink-0 flex-wrap items-center justify-center gap-1 pb-2.5">
        <button
          type="button"
          aria-label="缩小"
          onClick={() => zoom(-0.25)}
          className="dm-fm-iconbtn inline-flex h-9 w-9 items-center justify-center rounded-lg text-foreground/70 transition-colors hover:bg-default-100 hover:text-foreground"
        >
          <RiSubtractLine className="h-4 w-4" aria-hidden />
        </button>
        <span className="w-12 text-center font-mono text-xs text-foreground/70">
          {Math.round(scale * 100)}%
        </span>
        <button
          type="button"
          aria-label="放大"
          onClick={() => zoom(0.25)}
          className="dm-fm-iconbtn inline-flex h-9 w-9 items-center justify-center rounded-lg text-foreground/70 transition-colors hover:bg-default-100 hover:text-foreground"
        >
          <RiAddLine className="h-4 w-4" aria-hidden />
        </button>
        <button
          type="button"
          aria-label="旋转"
          onClick={() => setRotation((r) => (r + 90) % 360)}
          className="dm-fm-iconbtn inline-flex h-9 w-9 items-center justify-center rounded-lg text-foreground/70 transition-colors hover:bg-default-100 hover:text-foreground"
        >
          <RiRestartLine className="h-4 w-4" aria-hidden />
        </button>
        <button
          type="button"
          onClick={() => {
            setScale(1);
            setRotation(0);
            setOffset({ x: 0, y: 0 });
          }}
          className="dm-fm-iconbtn inline-flex h-9 items-center rounded-lg px-3 text-xs text-foreground/75 transition-colors hover:bg-default-100 hover:text-foreground"
        >
          重置
        </button>
        {dims && (
          <span className="ml-2 font-mono text-[11px] text-muted">
            {dims.w}×{dims.h}
          </span>
        )}
      </div>
      <div
        className={`flex min-h-0 flex-1 items-center justify-center overflow-hidden rounded-lg bg-black/60 ${
          scale > 1 ? 'cursor-grab active:cursor-grabbing' : ''
        }`}
        onWheel={(e) => {
          e.preventDefault();
          zoom(e.deltaY < 0 ? 0.25 : -0.25);
        }}
        onDoubleClick={() => zoom(scale === 1 ? 1 : -scale + 1)}
        onPointerDown={(e) => {
          if (scale <= 1) return;
          drag.current = { x: e.clientX, y: e.clientY, ox: offset.x, oy: offset.y };
          setDragging(true);
          (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
        }}
        onPointerMove={(e) => {
          const d = drag.current;
          if (!d) return;
          setOffset({ x: d.ox + (e.clientX - d.x), y: d.oy + (e.clientY - d.y) });
        }}
        onPointerUp={() => {
          drag.current = null;
          setDragging(false);
        }}
        onPointerCancel={() => {
          drag.current = null;
          setDragging(false);
        }}
      >
        <img
          src={url}
          alt={name}
          draggable={false}
          onLoad={(e) =>
            setDims({ w: e.currentTarget.naturalWidth, h: e.currentTarget.naturalHeight })
          }
          onError={onError}
          className="max-h-full max-w-full select-none object-contain"
          style={{
            transform: `translate(${offset.x}px, ${offset.y}px) scale(${scale}) rotate(${rotation}deg)`,
            transition: dragging ? 'none' : 'transform 120ms ease-out',
          }}
        />
      </div>
    </div>
  );
}

export interface FilePreviewPaneProps {
  entry: FileEntry;
  /** 是否为当前激活标签；隐藏的标签仍保留完整状态 */
  active: boolean;
  /** 标签序号（从 1 开始） */
  position: number;
  count: number;
  onClose: () => void;
  onPrev?: () => void;
  onNext?: () => void;
  onSaved?: () => void;
  onExtract?: (entry: FileEntry) => void;
  /** 编辑内容与已保存内容不一致时通知父级（标签未保存圆点） */
  onDirtyChange?: (path: string, dirty: boolean) => void;
}

export function FilePreviewPane({
  entry,
  active,
  position,
  count,
  onClose,
  onPrev,
  onNext,
  onSaved,
  onExtract,
  onDirtyChange,
}: FilePreviewPaneProps) {
  const kind = getPreviewKind(entry.name);
  const ext = fileExtension(entry.name);
  const needsText =
    kind === 'text' || kind === 'markdown' || kind === 'csv' || kind === 'json' || kind === 'html';

  const [loading, setLoading] = useState(needsText);
  const [loadingMore, setLoadingMore] = useState(false);
  const [loadingAll, setLoadingAll] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const cancelAllRef = useRef(false);
  const mediaRef = useRef<HTMLMediaElement>(null);
  const [isBinary, setIsBinary] = useState(false);
  const [lossy, setLossy] = useState(false);
  const [content, setContent] = useState('');
  /** 最近一次从磁盘读到的内容；用于判断编辑区是否有未保存修改 */
  const [savedContent, setSavedContent] = useState('');
  const [loadedBytes, setLoadedBytes] = useState(0);
  const [totalSize, setTotalSize] = useState(entry.size);
  const [truncated, setTruncated] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [justSaved, setJustSaved] = useState(false);
  const savedTimer = useRef<number | null>(null);
  const [view, setView] = useState<'preview' | 'edit'>('preview');
  const [htmlMode, setHtmlMode] = useState<'preview' | 'code' | 'edit'>('preview');

  const path = entry.path;
  const name = entry.name;
  const mediaUrl = previewUrl(path);

  useEffect(() => {
    if (!needsText) return;
    let cancelled = false;
    readFile(path, 0, FIRST_CHUNK)
      .then((data) => {
        if (cancelled) return;
        setTotalSize(data.total_size);
        setLoadedBytes(data.read_size);
        setTruncated(data.truncated);
        setIsBinary(data.is_binary);
        setLossy(data.encoding === 'utf-8-lossy');
        const text = data.content ?? '';
        setContent(text);
        setSavedContent(text);
        if (data.is_binary) setError('该文件不是 UTF-8 文本，无法按文本预览');
      })
      .catch((e) => {
        if (!cancelled) setError(errorMessage(e, '读取文件失败'));
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [path, needsText]);

  // 标签隐藏时保留滚动位置和编辑状态，但只有激活标签响应 Esc
  useEffect(() => {
    if (!active) mediaRef.current?.pause();
    if (!active) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return;
      const target = e.target as HTMLElement | null;
      if (target?.closest('.cm-editor, input, textarea, [contenteditable="true"]')) return;
      onClose();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [active, onClose]);

  const dirty = content !== savedContent;
  useEffect(() => {
    onDirtyChange?.(path, dirty);
  }, [dirty, path, onDirtyChange]);

  useEffect(
    () => () => {
      if (savedTimer.current) window.clearTimeout(savedTimer.current);
    },
    [],
  );

  const loadMore = async () => {
    if (loadingMore || loadingAll) return;
    setLoadingMore(true);
    setLoadError(null);
    try {
      const data = await readFile(path, loadedBytes, NEXT_CHUNK);
      const chunk = data.content ?? '';
      setContent((c) => c + chunk);
      // 加载更多属于读取原始内容，不应把它算成未保存修改
      setSavedContent((c) => c + chunk);
      setLoadedBytes(loadedBytes + data.read_size);
      setTruncated(data.truncated);
      setTotalSize(data.total_size);
    } catch (e) {
      setLoadError(errorMessage(e, '加载更多失败'));
    } finally {
      setLoadingMore(false);
    }
  };

  // 一次读完剩余内容；大文件按 1MB 分块，避免单次请求过大或阻塞太久
  const loadAll = async () => {
    if (loadingMore || loadingAll) return;
    if (totalSize > LOAD_ALL_CONFIRM_BYTES) {
      const mb = (totalSize / 1024 / 1024).toFixed(1);
      if (!window.confirm(`该文件约 ${mb} MB，全部加载会占用较多手机内存，继续吗？`)) {
        return;
      }
    }
    setLoadingAll(true);
    setLoadError(null);
    cancelAllRef.current = false;
    let offset = loadedBytes;
    let acc = content;
    let chunks = 0;
    try {
      for (;;) {
        if (cancelAllRef.current) break;
        const data = await readFile(path, offset, MAX_CHUNK);
        acc += data.content ?? '';
        offset += data.read_size;
        chunks += 1;
        setLoadedBytes(offset);
        setTotalSize(data.total_size);
        setTruncated(data.truncated);
        // 逐块刷新会让 CodeMirror 反复重建文档，约每 8MB 提交一次
        if (!data.truncated || chunks % 8 === 0 || data.read_size === 0) {
          setContent(acc);
          setSavedContent(acc);
        }
        if (!data.truncated || data.read_size === 0) break;
      }
      setContent(acc);
      setSavedContent(acc);
    } catch (e) {
      setContent(acc);
      setSavedContent(acc);
      if (!cancelAllRef.current) setLoadError(errorMessage(e, '全部加载失败'));
    } finally {
      setLoadingAll(false);
    }
  };

  // 标签关闭时中止「全部加载」循环
  useEffect(
    () => () => {
      cancelAllRef.current = true;
    },
    [],
  );

  const canEdit =
    (kind === 'text' ||
      kind === 'markdown' ||
      kind === 'csv' ||
      kind === 'json' ||
      kind === 'html') &&
    !isBinary &&
    !lossy &&
    !truncated &&
    !loading;
  const hasViewToggle = kind === 'text' || kind === 'markdown' || kind === 'csv' || kind === 'json';
  const showSave =
    canEdit && (kind === 'html' ? htmlMode === 'edit' : !hasViewToggle || view === 'edit');

  const handleSave = async () => {
    if (!canEdit) return;
    setSaving(true);
    setError(null);
    try {
      await writeFile(path, content, false, totalSize);
      // 保存后文件大小可能变化；同步更新，否则同一标签页第二次保存会触发 expected_size 冲突
      const nextSize = new TextEncoder().encode(content).length;
      setTotalSize(nextSize);
      setLoadedBytes(nextSize);
      setTruncated(false);
      setSavedContent(content);
      setJustSaved(true);
      if (savedTimer.current) window.clearTimeout(savedTimer.current);
      savedTimer.current = window.setTimeout(() => setJustSaved(false), 1500);
      onSaved?.();
    } catch (e) {
      setError(errorMessage(e, '保存失败'));
    } finally {
      setSaving(false);
    }
  };

  const imageUnsupported = ['heic', 'heif'].includes(ext);
  const isImage = kind === 'image';
  const kindLabel: Record<string, string> = {
    image: '图片',
    video: '视频',
    audio: '音频',
    pdf: 'PDF',
    markdown: 'Markdown',
    csv: '表格',
    json: 'JSON',
    html: '网页',
    text: '文本',
    archive: '压缩包',
    binary: '二进制',
  };

  return (
    <div
      className="flex h-full min-h-0 w-full flex-col overflow-hidden bg-content1"
      aria-label={name}
    >
      <div className="flex shrink-0 flex-wrap items-center gap-1 border-b border-default-200 px-1.5 py-1 sm:gap-2 sm:px-3 sm:py-1.5">
        <KindIcon kind={kind} className="ml-1 h-4 w-4 shrink-0 text-foreground/60" />
        <div className="flex min-w-0 flex-1 items-center gap-2">
          <span
            className="hidden truncate font-mono text-[11px] text-foreground/55 sm:inline"
            title={path}
          >
            {path}
          </span>
          <span className="hidden shrink-0 text-[11px] text-muted sm:inline">
            {formatSize(totalSize || entry.size)} · {formatTime(entry.modified)}
          </span>
          {dirty && (
            <span className="dm-pill dm-pill--warning shrink-0">
              <span className="h-1.5 w-1.5 rounded-full bg-warning" aria-hidden />
              未保存
            </span>
          )}
        </div>
        <Chip size="sm" variant="soft" className="hidden sm:inline-flex">
          {kindLabel[kind] ?? kind}
        </Chip>

        {kind === 'html' && !isBinary && (
          <div className="dm-seg shrink-0" role="group" aria-label="网页视图模式">
            <button
              type="button"
              className="dm-seg__btn"
              aria-pressed={htmlMode === 'preview'}
              onClick={() => setHtmlMode('preview')}
            >
              <RiEyeLine className="h-3.5 w-3.5" aria-hidden /> 网页
            </button>
            <button
              type="button"
              className="dm-seg__btn"
              aria-pressed={htmlMode === 'code'}
              onClick={() => setHtmlMode('code')}
              disabled={loading}
              title={loading ? '加载中…' : '查看源码'}
            >
              <RiCodeLine className="h-3.5 w-3.5" aria-hidden /> 代码
            </button>
            <button
              type="button"
              className="dm-seg__btn"
              aria-pressed={htmlMode === 'edit'}
              onClick={() => setHtmlMode('edit')}
              disabled={!canEdit}
              title={!canEdit ? '文件未完整加载，已禁用编辑' : '编辑'}
            >
              <RiEditLine className="h-3.5 w-3.5" aria-hidden /> 编辑
            </button>
          </div>
        )}

        {hasViewToggle && !isBinary && (
          <div className="dm-seg shrink-0" role="group" aria-label="预览或编辑">
            <button
              type="button"
              className="dm-seg__btn"
              aria-pressed={view === 'preview'}
              onClick={() => setView('preview')}
            >
              <RiEyeLine className="h-3.5 w-3.5" aria-hidden /> 预览
            </button>
            <button
              type="button"
              className="dm-seg__btn"
              aria-pressed={view === 'edit'}
              onClick={() => setView('edit')}
              disabled={!canEdit}
              title={!canEdit ? '文件未完整加载，已禁用编辑' : '编辑'}
            >
              <RiEditLine className="h-3.5 w-3.5" aria-hidden /> 编辑
            </button>
          </div>
        )}

        {showSave && (
          <Button
            size="sm"
            variant={dirty ? 'primary' : 'secondary'}
            onPress={handleSave}
            isDisabled={saving || !dirty}
            className="font-medium"
          >
            {saving ? '保存中…' : justSaved ? '已保存' : dirty ? '保存更改' : '已保存'}
          </Button>
        )}
        {kind === 'image' && (
          <button
            type="button"
            aria-label="在新标签打开"
            title="在新标签打开"
            onClick={() => window.open(mediaUrl, '_blank')}
            className="dm-fm-iconbtn inline-flex h-9 w-9 items-center justify-center rounded-lg text-foreground/65 transition-colors hover:bg-default-100 hover:text-foreground"
          >
            <RiExternalLinkLine className="h-4 w-4" aria-hidden />
          </button>
        )}
        <button
          type="button"
          aria-label="下载"
          title="下载"
          onClick={() => window.open(downloadUrl(path), '_blank')}
          className="dm-fm-iconbtn inline-flex h-9 w-9 items-center justify-center rounded-lg text-foreground/65 transition-colors hover:bg-default-100 hover:text-foreground"
        >
          <RiDownloadLine className="h-4 w-4" aria-hidden />
        </button>
        <button
          type="button"
          aria-label="关闭"
          title="关闭"
          onClick={onClose}
          className="dm-fm-iconbtn inline-flex h-9 w-9 items-center justify-center rounded-lg text-foreground/65 transition-colors hover:bg-default-100 hover:text-foreground"
        >
          <RiCloseLine className="h-4 w-4" aria-hidden />
        </button>
      </div>

      <div className="relative min-h-0 flex-1 overflow-auto overscroll-contain p-2.5 sm:p-4">
        {lossy && !isBinary && (
          <div className="mb-2 flex items-start gap-1.5 rounded-md bg-warning/10 px-2 py-1.5 text-[11px] text-warning">
            <RiErrorWarningLine className="mt-0.5 h-3.5 w-3.5 shrink-0" />
            文件包含非 UTF-8 字节，已用替换字符显示；为避免写坏文件，编辑已禁用
          </div>
        )}
        {loading && (
          <div className="dm-empty h-full" role="status">
            <Spinner size="md" />
            正在读取文件…
          </div>
        )}

        {!loading && error && isImage && (
          <div className="flex h-full flex-col items-center justify-center gap-3 text-foreground/60">
            <RiErrorWarningLine className="h-10 w-10" />
            <p className="text-sm">{error}</p>
            <div className="flex gap-2">
              <Button size="sm" variant="secondary" onPress={() => window.open(mediaUrl, '_blank')}>
                在新标签打开
              </Button>
              <Button
                size="sm"
                variant="secondary"
                onPress={() => window.open(downloadUrl(path), '_blank')}
              >
                下载
              </Button>
            </div>
          </div>
        )}

        {!loading && error && !isImage && !isBinary && (
          <div className="flex h-full flex-col items-center justify-center gap-3 text-foreground/60">
            <RiErrorWarningLine className="h-10 w-10" />
            <p className="text-sm">{error}</p>
            <Button
              size="sm"
              variant="secondary"
              onPress={() => window.open(downloadUrl(path), '_blank')}
            >
              下载文件
            </Button>
          </div>
        )}

        {!loading && isBinary && (
          <div className="flex h-full flex-col items-center justify-center gap-3 text-foreground/60">
            <RiFileLine className="h-10 w-10" />
            <p className="text-sm">该文件是二进制或非 UTF-8 文本，暂不支持预览</p>
            <Button
              size="sm"
              variant="secondary"
              onPress={() => window.open(downloadUrl(path), '_blank')}
            >
              下载文件
            </Button>
          </div>
        )}

        {!loading && !error && kind === 'image' && (
          <div className="h-full">
            {imageUnsupported ? (
              <div className="flex h-full flex-col items-center justify-center gap-3 text-foreground/60">
                <RiImageLine className="h-10 w-10" />
                <p className="text-sm">浏览器不支持 {ext.toUpperCase()} 预览</p>
                <Button
                  size="sm"
                  variant="secondary"
                  onPress={() => window.open(downloadUrl(path), '_blank')}
                >
                  下载后查看
                </Button>
              </div>
            ) : (
              <ImageViewer
                key={path}
                url={mediaUrl}
                name={name}
                onError={() => setError('图片解码失败或格式不支持')}
              />
            )}
          </div>
        )}

        {!loading && !error && kind === 'video' && (
          <div className="flex h-full items-center justify-center">
            <video
              ref={(el) => {
                mediaRef.current = el;
              }}
              src={mediaUrl}
              controls
              playsInline
              preload="metadata"
              onError={() => setError('视频加载失败，可能是编码不受支持')}
              className="max-h-full max-w-full rounded-md bg-black"
            >
              您的浏览器不支持视频播放
            </video>
          </div>
        )}

        {!loading && !error && kind === 'audio' && (
          <div className="flex h-full flex-col items-center justify-center gap-4">
            <RiMusicLine className="h-12 w-12 text-foreground/40" />
            <audio
              ref={(el) => {
                mediaRef.current = el;
              }}
              src={mediaUrl}
              controls
              preload="metadata"
              onError={() => setError('音频加载失败')}
              className="w-full max-w-md"
            />
            <p className="text-xs text-foreground/40">{name}</p>
          </div>
        )}

        {!loading && !error && kind === 'pdf' && (
          <div className="flex h-full flex-col gap-2">
            <iframe
              src={mediaUrl}
              title={name}
              className="min-h-[50vh] w-full flex-1 rounded-md border border-default-200 bg-white"
            />
            <p className="text-center text-[11px] text-muted">
              移动端浏览器可能不允许内嵌 PDF，可
              <button
                type="button"
                className="mx-1 text-accent underline"
                onClick={() => window.open(mediaUrl, '_blank')}
              >
                在新标签打开
              </button>
            </p>
          </div>
        )}

        {!loading && !error && kind === 'html' && htmlMode === 'preview' && (
          <div className="flex h-full min-h-0 flex-col gap-2">
            <iframe
              src={mediaUrl}
              title={name}
              sandbox=""
              className="min-h-[50vh] w-full flex-1 rounded-md border border-default-200 bg-white"
            />
            <p className="shrink-0 text-center text-[11px] text-muted">
              预览已禁用脚本，避免本地 HTML 调用本机接口；需要脚本的页面请切换「代码」查看源码
            </p>
          </div>
        )}

        {!loading && !error && kind === 'html' && htmlMode === 'code' && (
          <CodePreview
            content={content}
            filename={name}
            disableFormat={truncated}
            className="h-full"
          />
        )}

        {!loading && !error && kind === 'html' && htmlMode === 'edit' && (
          <CodePreview
            key="html-edit"
            content={content}
            filename={name}
            editable
            onChange={setContent}
            className="h-full"
          />
        )}

        {!loading && !error && kind === 'archive' && (
          <div className="flex h-full flex-col items-center justify-center gap-3 text-foreground/70">
            <RiFileZipLine className="h-10 w-10" />
            <p className="text-sm">{name}</p>
            <p className="text-xs text-muted">压缩包暂不支持内容预览</p>
            {onExtract && (
              <Button
                size="sm"
                variant="secondary"
                onPress={() => {
                  onExtract(entry);
                  onClose();
                }}
              >
                解压到当前目录
              </Button>
            )}
          </div>
        )}

        {!loading &&
          !error &&
          kind === 'markdown' &&
          (view === 'preview' ? (
            <MarkdownPreview content={content} />
          ) : (
            <CodePreview
              key="markdown-edit"
              content={content}
              filename={name}
              editable
              onChange={setContent}
              className="h-full"
            />
          ))}

        {!loading &&
          !error &&
          kind === 'text' &&
          (view === 'preview' ? (
            <CodePreview
              key="text-preview"
              content={content}
              filename={name}
              disableFormat={truncated}
              className="h-full"
            />
          ) : (
            <CodePreview
              key="text-edit"
              content={content}
              filename={name}
              editable
              onChange={setContent}
              className="h-full"
            />
          ))}

        {!loading &&
          !error &&
          kind === 'csv' &&
          (view === 'preview' ? (
            <CsvPreview content={content} filename={name} />
          ) : (
            <CodePreview
              key="csv-edit"
              content={content}
              filename={name}
              editable
              onChange={setContent}
              className="h-full"
            />
          ))}

        {!loading &&
          !error &&
          kind === 'json' &&
          (view === 'preview' ? (
            <JsonPreview content={content} />
          ) : (
            <CodePreview
              key="json-edit"
              content={content}
              filename={name}
              editable
              onChange={setContent}
              className="h-full"
            />
          ))}
      </div>

      {needsText && (truncated || loadError) && !(kind === 'html' && htmlMode === 'preview') && (
        <div className="flex shrink-0 flex-wrap items-center gap-2 border-t border-default-200 px-3 py-2.5 text-[11.5px] text-muted">
          {truncated && (
            <span>
              已加载 {formatSize(loadedBytes)} / {formatSize(totalSize)}
              {totalSize > 0 &&
                `（${Math.min(100, Math.round((loadedBytes / totalSize) * 100))}%）`}
              ，未完整加载时编辑已禁用
            </span>
          )}
          {truncated && (
            <>
              <Button
                size="sm"
                variant="ghost"
                onPress={loadMore}
                isDisabled={loadingMore || loadingAll}
              >
                {loadingMore ? '加载中…' : '加载更多'}
              </Button>
              <Button
                size="sm"
                variant="secondary"
                onPress={loadingAll ? () => (cancelAllRef.current = true) : loadAll}
                isDisabled={loadingMore}
              >
                {loadingAll ? (
                  <>
                    <RiStopLine className="h-3.5 w-3.5" /> 停止
                  </>
                ) : (
                  '全部加载'
                )}
              </Button>
            </>
          )}
          {loadError && <span className="text-danger">{loadError}</span>}
        </div>
      )}

      {count > 1 && (
        <div className="flex shrink-0 items-center justify-between gap-2 border-t border-default-200 px-2 py-1.5 sm:px-3">
          <Button size="sm" variant="ghost" isDisabled={!onPrev} onPress={onPrev}>
            <RiArrowLeftLine className="h-4 w-4" aria-hidden /> 上一个
          </Button>
          <span className="font-mono text-[11px] text-muted">
            {position} / {count}
          </span>
          <Button size="sm" variant="ghost" isDisabled={!onNext} onPress={onNext}>
            下一个 <RiArrowRightLine className="h-4 w-4" aria-hidden />
          </Button>
        </div>
      )}
    </div>
  );
}

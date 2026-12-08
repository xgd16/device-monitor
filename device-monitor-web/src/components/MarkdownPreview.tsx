import { useState, useCallback, useEffect, useRef, type ReactNode } from 'react';
import ReactMarkdown from 'react-markdown';
import remarkGfm from 'remark-gfm';
import { RiFileCopyLine, RiCheckLine, RiMagicLine, RiLoader4Line } from '@remixicon/react';
import CodeMirror, { type ReactCodeMirrorRef } from '@uiw/react-codemirror';
import { githubDark, githubLight } from '@uiw/codemirror-theme-github';
import { LanguageDescription, StreamLanguage } from '@codemirror/language';
import { languages } from '@codemirror/language-data';
import { properties } from '@codemirror/legacy-modes/mode/properties';
import { makefile } from 'codemirror-lang-makefile';
import type { Extension } from '@codemirror/state';
import {
  highlightCode,
  guessLangFromFilename,
  normalizeHighlightLang,
} from '../utils/highlightCode';
import { canFormatCode, formatCode } from '../utils/formatCode';

function CopyButton({ text }: { text: string }) {
  const [copied, setCopied] = useState(false);

  const handleCopy = useCallback(async () => {
    let ok = false;
    try {
      if (navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(text);
        ok = true;
      }
    } catch {
      // 局域网 http 不是安全上下文，clipboard API 不可用，走 execCommand 兜底
    }
    if (!ok) {
      const ta = document.createElement('textarea');
      ta.value = text;
      ta.style.position = 'fixed';
      ta.style.left = '-9999px';
      document.body.appendChild(ta);
      ta.select();
      try {
        ok = document.execCommand('copy');
      } catch {
        ok = false;
      } finally {
        ta.remove();
      }
    }
    if (ok) {
      setCopied(true);
      window.setTimeout(() => setCopied(false), 2000);
    }
  }, [text]);

  return (
    <button
      type="button"
      onClick={handleCopy}
      className="inline-flex items-center gap-1 rounded px-2 py-0.5 font-mono text-[10px] opacity-60 transition-colors hover:bg-default-200/80 hover:opacity-100"
    >
      {copied ? (
        <>
          <RiCheckLine className="h-3 w-3 text-success" /> 已复制
        </>
      ) : (
        <>
          <RiFileCopyLine className="h-3 w-3" /> 复制
        </>
      )}
    </button>
  );
}

function MarkdownCodeBlock({ className, children }: { className?: string; children?: ReactNode }) {
  const text = String(children ?? '').replace(/\n$/, '');
  const isBlock = Boolean(className);

  if (!isBlock) {
    return <code className="dm-md-inline-code">{children}</code>;
  }

  const rawLang = className?.replace(/language-/, '') ?? '';
  const { html, language } = highlightCode(text, rawLang || undefined);

  return (
    <div className="dm-md-code-block not-prose">
      <div className="dm-md-code-toolbar">
        <span>{normalizeHighlightLang(language) || 'text'}</span>
        <CopyButton text={text} />
      </div>
      <pre className="dm-md-pre">
        <code className={`hljs ${className ?? ''}`} dangerouslySetInnerHTML={{ __html: html }} />
      </pre>
    </div>
  );
}

interface MarkdownPreviewProps {
  content: string;
  className?: string;
}

export function MarkdownPreview({ content, className }: MarkdownPreviewProps) {
  return (
    <article className={`dm-markdown max-w-3xl mx-auto ${className ?? ''}`}>
      <ReactMarkdown
        remarkPlugins={[remarkGfm]}
        components={{
          pre: ({ children }) => <>{children}</>,
          code: MarkdownCodeBlock,
          table: ({ children, ...props }) => (
            <div className="dm-md-table-wrap">
              <table className="dm-md-table" {...props}>
                {children}
              </table>
            </div>
          ),
        }}
      >
        {content}
      </ReactMarkdown>
    </article>
  );
}

interface CodePreviewProps {
  content: string;
  language?: string;
  filename?: string;
  className?: string;
  /** 可编辑模式（默认只读预览） */
  editable?: boolean;
  onChange?: (value: string) => void;
  /** 文件只加载了前 256KB 时禁用格式化，避免对半截代码做格式化 */
  disableFormat?: boolean;
}

const SYSTEMD_EXT =
  /\.(service|socket|timer|target|mount|automount|path|slice|scope|device|swap)$/i;
const CONFIG_EXT = /\.(conf|cfg|ini|in|env|properties|desktop)$/i;

/**
 * 专业代码查看器：CodeMirror 6 + GitHub 主题。
 * 自带行号、折叠、Ctrl+F 搜索、选择；语言包按需加载（language-data），
 * systemd/.service 与 ini/conf 用 properties 语法，Makefile 用专用语法。
 */
export function CodePreview({
  content,
  language,
  filename,
  className,
  editable = false,
  onChange,
  disableFormat = false,
}: CodePreviewProps) {
  const [languageExt, setLanguageExt] = useState<Extension | null>(null);
  const [langName, setLangName] = useState('');
  const [formatted, setFormatted] = useState<string | null>(null);
  const [formatting, setFormatting] = useState(false);
  const [formatError, setFormatError] = useState<string | null>(null);
  const cmRef = useRef<ReactCodeMirrorRef>(null);
  const [dark, setDark] = useState(
    () => document.documentElement.getAttribute('data-theme') !== 'light',
  );

  useEffect(() => {
    const el = document.documentElement;
    const observer = new MutationObserver(() => {
      setDark(el.getAttribute('data-theme') !== 'light');
    });
    observer.observe(el, { attributes: true, attributeFilter: ['data-theme'] });
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    let cancelled = false;
    const lower = (filename ?? '').toLowerCase();
    const load = async () => {
      let ext: Extension | null = null;
      let name = '';

      if (lower === 'makefile' || /\.(mk|mak)$/.test(lower)) {
        ext = makefile();
        name = 'makefile';
      } else if (lower === 'dockerfile' || lower.endsWith('.dockerfile')) {
        const desc = languages.find((l) => l.name === 'Dockerfile');
        if (desc) {
          ext = await desc.load();
          name = 'dockerfile';
        }
      } else if (/nginx/.test(lower)) {
        const desc = languages.find((l) => l.name === 'Nginx');
        if (desc) {
          ext = await desc.load();
          name = 'nginx';
        }
      } else if (SYSTEMD_EXT.test(lower)) {
        ext = StreamLanguage.define(properties);
        name = 'systemd';
      } else if (CONFIG_EXT.test(lower)) {
        ext = StreamLanguage.define(properties);
        name = 'ini';
      } else {
        const desc = LanguageDescription.matchFilename(languages, filename ?? '');
        if (desc) {
          ext = await desc.load();
          name = desc.name;
        }
      }

      if (!cancelled) {
        setLanguageExt(ext);
        setLangName(name);
      }
    };

    void load().catch(() => {
      if (!cancelled) {
        setLanguageExt(null);
        setLangName('');
      }
    });
    return () => {
      cancelled = true;
    };
  }, [filename]);

  const canFormat = !disableFormat && canFormatCode(filename ?? '');
  const displayContent = editable ? content : (formatted ?? content);

  const handleFormat = useCallback(async () => {
    if (!filename || formatting) return;
    setFormatting(true);
    setFormatError(null);
    try {
      if (editable) {
        // 编辑态：格式化当前编辑区（可 Ctrl+Z 撤销），不自动写文件
        const view = cmRef.current?.view;
        const source = view ? view.state.doc.toString() : content;
        const result = await formatCode(source, filename);
        if (view) {
          view.dispatch({
            changes: { from: 0, to: view.state.doc.length, insert: result },
          });
        }
        onChange?.(result);
      } else if (formatted) {
        setFormatted(null);
      } else {
        const result = await formatCode(content, filename);
        setFormatted(result);
      }
    } catch (e) {
      setFormatError(e instanceof Error ? e.message : '格式化失败');
    } finally {
      setFormatting(false);
    }
  }, [content, editable, filename, formatted, formatting, onChange]);

  const label =
    (langName ? langName.toLowerCase() : '') ||
    (language ? language.toLowerCase() : '') ||
    (filename ? (guessLangFromFilename(filename) ?? 'text') : 'text');

  return (
    <div className={`dm-md-code-block dm-code-preview ${className ?? ''}`}>
      <div className="dm-md-code-toolbar">
        <div className="flex min-w-0 items-center gap-2">
          <span className="shrink-0">{label}</span>
          {formatted && !editable && (
            <span
              className="hidden truncate rounded bg-success/10 px-1.5 py-0.5 text-[10px] text-success sm:inline"
              title="格式化仅用于查看，不会修改文件内容"
            >
              已格式化 · 仅预览
            </span>
          )}
          {formatError && (
            <span className="truncate text-[10px] text-danger" title={formatError}>
              格式化失败
            </span>
          )}
        </div>
        <div className="flex shrink-0 items-center gap-1">
          {canFormat && (
            <button
              type="button"
              onClick={handleFormat}
              disabled={formatting}
              title={
                editable
                  ? '格式化编辑区（需点保存才写入文件）'
                  : formatted
                    ? '还原原始代码'
                    : '格式化仅用于预览，不修改文件'
              }
              className="inline-flex items-center gap-1 rounded px-2 py-0.5 font-mono text-[10px] opacity-60 transition-colors hover:bg-default-200/80 hover:opacity-100 disabled:opacity-40"
            >
              {formatting ? (
                <RiLoader4Line className="h-3 w-3 animate-spin" />
              ) : (
                <RiMagicLine className="h-3 w-3" />
              )}
              {formatting ? '格式化中…' : !editable && formatted ? '还原' : '格式化'}
            </button>
          )}
          <CopyButton text={displayContent} />
        </div>
      </div>
      <div className="dm-code-editor">
        <CodeMirror
          ref={cmRef}
          value={displayContent}
          height="100%"
          readOnly={!editable}
          editable={editable}
          onChange={editable ? (value) => onChange?.(value) : undefined}
          theme={dark ? githubDark : githubLight}
          extensions={languageExt ? [languageExt] : []}
          basicSetup={{
            lineNumbers: true,
            foldGutter: true,
            highlightActiveLine: editable,
            highlightActiveLineGutter: editable,
            autocompletion: false,
            closeBrackets: false,
            bracketMatching: false,
            indentOnInput: editable,
          }}
          className="dm-codemirror"
        />
      </div>
    </div>
  );
}

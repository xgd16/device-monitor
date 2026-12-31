import { useCallback, useEffect, useRef, useState } from 'react';
import {
  RiAddLine,
  RiClipboardLine,
  RiCloseLine,
  RiDeleteBinLine,
  RiRefreshLine,
} from '@remixicon/react';
import { useTerminal, type TerminalActions, type TerminalStatus } from '../hooks/useTerminal';

interface Session {
  id: string;
  title: string;
  status: TerminalStatus;
}

let sessionCounter = 1;

function statusLabel(status: TerminalStatus): string {
  switch (status) {
    case 'connecting':
      return '连接中';
    case 'connected':
      return '已连接';
    case 'disconnected':
      return '已断开';
    case 'exited':
      return '已退出';
  }
}

function statusTone(status: TerminalStatus): 'success' | 'warning' | 'danger' | 'default' {
  switch (status) {
    case 'connected':
      return 'success';
    case 'connecting':
      return 'warning';
    case 'disconnected':
      return 'danger';
    case 'exited':
      return 'default';
  }
}

function statusDot(status: TerminalStatus): string {
  switch (status) {
    case 'connected':
      return 'bg-success';
    case 'connecting':
      return 'bg-warning animate-pulse';
    case 'disconnected':
      return 'bg-danger';
    case 'exited':
      return 'bg-default-400';
  }
}

/** 手机 / 平板快捷按键：直接向当前 PTY 发送控制序列 */
const QUICK_KEYS: { label: string; seq: string; title: string }[] = [
  { label: 'Esc', seq: '\x1b', title: 'Escape' },
  { label: 'Tab', seq: '\t', title: 'Tab' },
  { label: '^C', seq: '\x03', title: '中断 (Ctrl+C)' },
  { label: '^D', seq: '\x04', title: '结束输入 (Ctrl+D)' },
  { label: '^Z', seq: '\x1a', title: '挂起 (Ctrl+Z)' },
  { label: '^L', seq: '\x0c', title: '清屏 (Ctrl+L)' },
  { label: '↑', seq: '\x1b[A', title: '上一条历史' },
  { label: '↓', seq: '\x1b[B', title: '下一条历史' },
  { label: '←', seq: '\x1b[D', title: '光标左移' },
  { label: '→', seq: '\x1b[C', title: '光标右移' },
];

interface TerminalSessionProps {
  sessionId: string;
  active: boolean;
  onStatus: (id: string, status: TerminalStatus) => void;
  onActions: (id: string, actions: TerminalActions | null) => void;
}

/**
 * 常驻挂载：切标签页只切显隐，不销毁实例。
 * 旧实现切一次标签就重连一次，后端 PTY 直接被杀，多标签形同虚设。
 */
function TerminalSession({ sessionId, active, onStatus, onActions }: TerminalSessionProps) {
  const containerRef = useRef<HTMLDivElement>(null);
  const { status, paste, clear, reconnect, send } = useTerminal(containerRef, active);

  useEffect(() => {
    onStatus(sessionId, status);
  }, [sessionId, status, onStatus]);

  useEffect(() => {
    onActions(sessionId, { paste, clear, reconnect, send });
    return () => onActions(sessionId, null);
  }, [sessionId, paste, clear, reconnect, send, onActions]);

  return (
    <div
      ref={containerRef}
      className={`terminal-container absolute inset-0 ${active ? '' : 'hidden'}`}
    />
  );
}

interface TerminalPanelProps {
  fullPage?: boolean;
}

export function TerminalPanel({ fullPage = false }: TerminalPanelProps) {
  const [sessions, setSessions] = useState<Session[]>([
    { id: '1', title: '终端 1', status: 'connecting' },
  ]);
  const [activeId, setActiveId] = useState('1');
  const actionsRef = useRef(new Map<string, TerminalActions>());

  const handleStatus = useCallback((id: string, status: TerminalStatus) => {
    setSessions((prev) => {
      if (!prev.some((s) => s.id === id && s.status !== status)) return prev;
      return prev.map((s) => (s.id === id ? { ...s, status } : s));
    });
  }, []);

  const handleActions = useCallback((id: string, actions: TerminalActions | null) => {
    if (actions) actionsRef.current.set(id, actions);
    else actionsRef.current.delete(id);
  }, []);

  const addSession = () => {
    sessionCounter += 1;
    const id = String(sessionCounter);
    setSessions((prev) => [...prev, { id, title: `终端 ${sessionCounter}`, status: 'connecting' }]);
    setActiveId(id);
  };

  const closeSession = (id: string) => {
    if (sessions.length <= 1) return;
    const index = sessions.findIndex((s) => s.id === id);
    if (index < 0) return;
    const next = sessions.filter((s) => s.id !== id);
    if (activeId === id) {
      setActiveId(next[Math.max(0, index - 1)].id);
    }
    setSessions(next);
  };

  const active = sessions.find((s) => s.id === activeId) ?? sessions[0];
  const runAction = (name: 'paste' | 'clear' | 'reconnect') => {
    actionsRef.current.get(activeId)?.[name]();
  };
  const sendQuick = (seq: string) => {
    actionsRef.current.get(activeId)?.send(seq);
  };

  return (
    <div className="dm-term-shell" style={fullPage ? undefined : { height: '420px', flex: 'none' }}>
      <div className="dm-term-head">
        <span className="dm-panel__title">
          <span className="dm-label">终端</span>
        </span>
        <span className={`dm-pill dm-pill--${statusTone(active.status)}`} role="status">
          <span className={`h-1.5 w-1.5 rounded-full ${statusDot(active.status)}`} aria-hidden />
          {statusLabel(active.status)}
        </span>

        <div className="dm-term-tabs" role="tablist" aria-label="终端会话">
          {sessions.map((s) => (
            <div
              key={s.id}
              role="presentation"
              className="dm-term-tab"
              aria-selected={activeId === s.id}
            >
              <button
                type="button"
                role="tab"
                aria-selected={activeId === s.id}
                onClick={() => setActiveId(s.id)}
                className="flex min-h-8 items-center gap-1.5"
              >
                <span className={`h-1.5 w-1.5 shrink-0 rounded-full ${statusDot(s.status)}`} />
                {s.title}
              </button>
              {sessions.length > 1 && (
                <button
                  type="button"
                  aria-label={`关闭 ${s.title}`}
                  className="dm-term-tab__close"
                  onClick={() => closeSession(s.id)}
                >
                  <RiCloseLine className="h-3.5 w-3.5" aria-hidden />
                </button>
              )}
            </div>
          ))}
        </div>

        <button
          type="button"
          className="dm-iconbtn dm-term-new"
          onClick={addSession}
          aria-label="新建终端会话"
        >
          <RiAddLine className="h-4 w-4" aria-hidden />
          <span>新建</span>
        </button>
      </div>

      <div className="dm-term-body">
        {sessions.map((s) => (
          <TerminalSession
            key={s.id}
            sessionId={s.id}
            active={activeId === s.id}
            onStatus={handleStatus}
            onActions={handleActions}
          />
        ))}
      </div>

      <div
        className="dm-term-quickkeys dm-term-quickkeys--touch"
        role="toolbar"
        aria-label="快捷按键"
      >
        {QUICK_KEYS.map((k) => (
          <button
            key={k.label}
            type="button"
            className="dm-term-key"
            title={k.title}
            aria-label={k.title}
            onClick={() => sendQuick(k.seq)}
          >
            {k.label}
          </button>
        ))}
      </div>

      <div className="dm-term-foot">
        <button
          type="button"
          className="dm-term-key"
          onClick={() => runAction('paste')}
          aria-label="粘贴剪贴板内容"
        >
          <RiClipboardLine className="mr-1 h-3.5 w-3.5" aria-hidden />
          粘贴
        </button>
        <button
          type="button"
          className="dm-term-key"
          onClick={() => runAction('clear')}
          aria-label="清屏"
        >
          <RiDeleteBinLine className="mr-1 h-3.5 w-3.5" aria-hidden />
          清屏
        </button>
        {(active.status === 'disconnected' || active.status === 'exited') && (
          <button
            type="button"
            className="dm-term-key"
            onClick={() => runAction('reconnect')}
            aria-label="重新连接终端"
          >
            <RiRefreshLine className="mr-1 h-3.5 w-3.5" aria-hidden />
            重连
          </button>
        )}
        <span className="ml-auto hidden items-center gap-2 font-mono text-[10.5px] text-muted sm:flex">
          <span className="dm-live" aria-hidden />
          会话常驻 · 切换页面不中断
        </span>
      </div>
    </div>
  );
}

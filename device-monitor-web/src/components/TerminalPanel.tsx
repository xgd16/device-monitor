import { useCallback, useEffect, useRef, useState } from 'react';
import { Card, Button, Chip } from '@heroui/react';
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

function statusColor(status: TerminalStatus): 'success' | 'warning' | 'danger' | 'default' {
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
  const { status, paste, clear, reconnect } = useTerminal(containerRef, active);

  useEffect(() => {
    onStatus(sessionId, status);
  }, [sessionId, status, onStatus]);

  useEffect(() => {
    onActions(sessionId, { paste, clear, reconnect });
    return () => onActions(sessionId, null);
  }, [sessionId, paste, clear, reconnect, onActions]);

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

  return (
    <Card
      className={`flex flex-col overflow-hidden ${fullPage ? 'flex-1 min-h-0 h-full' : ''}`}
      style={fullPage ? undefined : { height: '420px' }}
    >
      <div className="flex items-center gap-2 px-3 py-2 border-b border-default-200 flex-wrap shrink-0">
        <span className="text-xs font-semibold text-foreground/70">Shell</span>
        <Chip size="sm" color={statusColor(active.status)} variant="soft">
          {statusLabel(active.status)}
        </Chip>
        <div className="flex-1" />
        <div className="flex items-center gap-1 overflow-x-auto max-w-[50%]">
          {sessions.map((s) => (
            <div
              key={s.id}
              className={`text-xs rounded-md flex items-center whitespace-nowrap transition-colors ${
                activeId === s.id
                  ? 'bg-accent/15 text-accent font-medium'
                  : 'text-foreground/50 hover:text-foreground/80 hover:bg-default-100'
              }`}
            >
              <button
                type="button"
                onClick={() => setActiveId(s.id)}
                className="pl-2 pr-1 py-1 flex items-center gap-1.5"
              >
                <span className={`w-1.5 h-1.5 rounded-full shrink-0 ${statusDot(s.status)}`} />
                {s.title}
              </button>
              {sessions.length > 1 && (
                <button
                  type="button"
                  aria-label={`关闭 ${s.title}`}
                  className="pr-2 pl-0.5 py-1 opacity-50 hover:opacity-100"
                  onClick={() => closeSession(s.id)}
                >
                  ×
                </button>
              )}
            </div>
          ))}
        </div>
        <Button size="sm" variant="ghost" onPress={addSession}>
          + 新建
        </Button>
      </div>

      <div className="flex-1 min-h-0 relative bg-[#1e1e1e]">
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

      <div className="flex items-center gap-2 px-3 py-2 border-t border-default-200 shrink-0">
        <Button size="sm" variant="ghost" onPress={() => actionsRef.current.get(activeId)?.paste()}>
          粘贴
        </Button>
        <Button size="sm" variant="ghost" onPress={() => actionsRef.current.get(activeId)?.clear()}>
          清屏
        </Button>
        {(active.status === 'disconnected' || active.status === 'exited') && (
          <Button
            size="sm"
            variant="secondary"
            onPress={() => actionsRef.current.get(activeId)?.reconnect()}
          >
            重连
          </Button>
        )}
      </div>
    </Card>
  );
}

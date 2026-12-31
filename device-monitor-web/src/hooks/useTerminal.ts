import { useCallback, useEffect, useRef, useState } from 'react';
import { Terminal } from '@xterm/xterm';
import { FitAddon } from '@xterm/addon-fit';
import { WebLinksAddon } from '@xterm/addon-web-links';
import { WebglAddon } from '@xterm/addon-webgl';

export type TerminalStatus = 'connecting' | 'connected' | 'disconnected' | 'exited';

export interface TerminalActions {
  paste: () => void;
  clear: () => void;
  reconnect: () => void;
  /** 直接向 PTY 发送原始字节（供手机/平板快捷按键使用） */
  send: (data: string) => void;
}

/** 经典深色终端配色，不随 App 主题切换 */
const TERMINAL_THEME = {
  background: '#1e1e1e',
  foreground: '#d4d4d4',
  cursor: '#aeafad',
  cursorAccent: '#1e1e1e',
  selectionBackground: '#264f78',
  selectionForeground: '#ffffff',
  black: '#000000',
  red: '#cd3131',
  green: '#0dbc79',
  yellow: '#e5e510',
  blue: '#2472c8',
  magenta: '#bc3fbc',
  cyan: '#11a8cd',
  white: '#e5e5e5',
  brightBlack: '#666666',
  brightRed: '#f14c4c',
  brightGreen: '#23d18b',
  brightYellow: '#f5f243',
  brightBlue: '#3b8eea',
  brightMagenta: '#d670d6',
  brightCyan: '#29b8db',
  brightWhite: '#ffffff',
};

/** 心跳间隔：必须小于服务端 idle 超时（180s），也小于常见代理 60s 空闲断连阈值 */
const PING_INTERVAL_MS = 20_000;
/** 超过这个时间没有任何服务端消息就认为链路已死，主动断开重连 */
const IDLE_TIMEOUT_MS = 55_000;
const RECONNECT_BASE_MS = 1_000;
const RECONNECT_MAX_MS = 10_000;
const encoder = new TextEncoder();

/**
 * 一个终端会话 = 一个 xterm 实例 + 一条 /ws/terminal 连接。
 *
 * 关键约束（踩过的坑，别改回去）：
 * - xterm 实例只在挂载时创建一次；重连只重建 WebSocket，绝不重复 `new Terminal()`，
 *   否则容器里会越叠越多渲染器，用久了浏览器直接卡死。
 * - 每条 socket 带序号，回调只处理当前序号的事件；旧 socket 迟到的 onclose 不能
 *   影响新 socket，否则会泄漏连接（后端 PTY 名额被占满后永远 429）。
 * - 切标签页不销毁会话（`visible` 只控制 fit/聚焦），否则每切一次就杀掉 shell。
 */
export function useTerminal(containerRef: React.RefObject<HTMLDivElement | null>, visible = true) {
  const termRef = useRef<Terminal | null>(null);
  const fitRef = useRef<FitAddon | null>(null);
  const webglRef = useRef<WebglAddon | null>(null);
  const webglTriedRef = useRef(false);
  const wsRef = useRef<WebSocket | null>(null);
  const socketSeq = useRef(0);
  const disposedRef = useRef(false);
  const exitedRef = useRef(false);
  const everConnectedRef = useRef(false);
  const attemptRef = useRef(0);
  const reconnectTimer = useRef<number | null>(null);
  const pingTimer = useRef<number | null>(null);
  const lastSeenRef = useRef(0);
  const visibleRef = useRef(visible);
  const connectRef = useRef<() => void>(() => {});
  const [status, setStatus] = useState<TerminalStatus>('connecting');

  useEffect(() => {
    visibleRef.current = visible;
  }, [visible]);

  const clearReconnectTimer = useCallback(() => {
    if (reconnectTimer.current != null) {
      window.clearTimeout(reconnectTimer.current);
      reconnectTimer.current = null;
    }
  }, []);

  const clearPingTimer = useCallback(() => {
    if (pingTimer.current != null) {
      window.clearInterval(pingTimer.current);
      pingTimer.current = null;
    }
  }, []);

  const sendResize = useCallback(() => {
    const term = termRef.current;
    const ws = wsRef.current;
    if (!term || !ws || ws.readyState !== WebSocket.OPEN) return;
    // 隐藏状态下尺寸为 0，fit() 会算出非法行列数
    if (!visibleRef.current) return;
    const el = containerRef.current;
    if (!el || el.clientWidth === 0 || el.clientHeight === 0) return;
    try {
      fitRef.current?.fit();
    } catch {
      return;
    }
    ws.send(JSON.stringify({ type: 'resize', cols: term.cols, rows: term.rows }));
  }, [containerRef]);

  const loadWebgl = useCallback(() => {
    if (webglTriedRef.current) return;
    const term = termRef.current;
    if (!term || !visibleRef.current) return;
    const el = containerRef.current;
    if (!el || el.clientWidth === 0 || el.clientHeight === 0) return;
    webglTriedRef.current = true;
    try {
      const addon = new WebglAddon();
      addon.onContextLoss(() => {
        // GPU 上下文丢失时退回 DOM 渲染，不要留在坏掉的 WebGL 上
        addon.dispose();
        if (webglRef.current === addon) webglRef.current = null;
      });
      term.loadAddon(addon);
      webglRef.current = addon;
    } catch {
      // 设备不支持 WebGL 时保持默认 DOM 渲染；每个终端只尝试一次，避免反复创建上下文
      webglTriedRef.current = true;
    }
  }, [containerRef]);

  const scheduleReconnect = useCallback(() => {
    if (disposedRef.current || exitedRef.current) return;
    if (reconnectTimer.current != null) return;
    const backoff = Math.min(
      RECONNECT_MAX_MS,
      RECONNECT_BASE_MS * 2 ** Math.min(attemptRef.current, 4),
    );
    const delay = backoff + Math.random() * 400;
    attemptRef.current += 1;
    reconnectTimer.current = window.setTimeout(() => {
      reconnectTimer.current = null;
      connectRef.current();
    }, delay);
  }, []);

  const connect = useCallback(() => {
    if (disposedRef.current) return;
    const term = termRef.current;
    if (!term) return;

    clearReconnectTimer();
    clearPingTimer();
    exitedRef.current = false;

    // 先彻底废弃上一条连接：清空回调再 close，避免它的 onclose 干扰新连接
    const prev = wsRef.current;
    wsRef.current = null;
    if (prev) {
      prev.onopen = prev.onmessage = prev.onclose = prev.onerror = null;
      try {
        prev.close(1000, 'reconnect');
      } catch {
        // ignore
      }
    }

    const seq = ++socketSeq.current;
    const protocol = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
    const ws = new WebSocket(`${protocol}//${window.location.host}/ws/terminal`);
    ws.binaryType = 'arraybuffer';
    wsRef.current = ws;
    setStatus('connecting');

    // 统一的"连接已丢失"处理：心跳超时会直接调用它，不能依赖 onclose —
    // 手机休眠/断网时 close 可能一直停在 CLOSING，浏览器根本不回调 onclose。
    const handleLost = () => {
      if (seq !== socketSeq.current) return;
      if (wsRef.current === ws) wsRef.current = null;
      clearPingTimer();
      if (disposedRef.current) return;
      if (exitedRef.current) {
        setStatus('exited');
        return;
      }
      setStatus('disconnected');
      scheduleReconnect();
    };

    ws.onopen = () => {
      if (seq !== socketSeq.current) return;
      attemptRef.current = 0;
      lastSeenRef.current = Date.now();
      setStatus('connected');
      if (everConnectedRef.current) {
        term.write('\r\n\x1b[90m[已重新连接]\x1b[0m\r\n');
      }
      everConnectedRef.current = true;
      sendResize();
      clearPingTimer();
      pingTimer.current = window.setInterval(() => {
        if (wsRef.current !== ws || ws.readyState !== WebSocket.OPEN) return;
        if (Date.now() - lastSeenRef.current > IDLE_TIMEOUT_MS) {
          // 服务端一直没有回 pong，链路已经死了（手机休眠/切网最常见）
          ws.onclose = null;
          try {
            ws.close(4000, 'heartbeat timeout');
          } catch {
            // ignore
          }
          handleLost();
          return;
        }
        ws.send(JSON.stringify({ type: 'ping' }));
      }, PING_INTERVAL_MS);
    };

    ws.onmessage = (event) => {
      if (seq !== socketSeq.current) return;
      lastSeenRef.current = Date.now();

      if (typeof event.data === 'string') {
        if (event.data.startsWith('{')) {
          try {
            const msg = JSON.parse(event.data) as { type?: string; code?: number };
            if (msg.type === 'exit') {
              exitedRef.current = true;
              clearPingTimer();
              setStatus('exited');
              term.writeln(`\r\n\x1b[33m[进程已退出，code=${msg.code ?? 0}]\x1b[0m`);
              return;
            }
            if (msg.type === 'pong') return;
          } catch {
            // 不是控制消息，按普通输出处理
          }
        }
        term.write(event.data);
        return;
      }

      if (event.data instanceof ArrayBuffer) {
        term.write(new Uint8Array(event.data));
        return;
      }

      if (event.data instanceof Blob) {
        void event.data.arrayBuffer().then((buf) => {
          if (seq === socketSeq.current) term.write(new Uint8Array(buf));
        });
      }
    };

    ws.onclose = handleLost;

    ws.onerror = () => {
      // onclose 一定会跟着来，状态与重连都交给它处理
      if (seq === socketSeq.current) setStatus('disconnected');
    };
  }, [clearPingTimer, clearReconnectTimer, scheduleReconnect, sendResize]);

  useEffect(() => {
    connectRef.current = connect;
  }, [connect]);

  // 创建 xterm 实例（整个生命周期只创建一次）
  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;

    disposedRef.current = false;
    const term = new Terminal({
      cursorBlink: true,
      fontSize: 14,
      lineHeight: 1.2,
      // 必须显式包含 CJK 字体：xterm 用 canvas 渲染，字体栈里没有中文字体时
      // 手机浏览器不会自动 fallback，中文会显示为空白/方块
      fontFamily:
        'ui-monospace, SFMono-Regular, "SF Mono", Menlo, "Cascadia Mono", Consolas, ' +
        '"Noto Sans Mono CJK SC", "Noto Sans CJK SC", "PingFang SC", "Source Han Sans SC", ' +
        '"WenQuanYi Zen Hei", "Microsoft YaHei", "Droid Sans Fallback", monospace',
      theme: TERMINAL_THEME,
      scrollback: 5000,
      allowTransparency: false,
    });
    const fit = new FitAddon();
    term.loadAddon(fit);
    term.loadAddon(new WebLinksAddon());
    term.open(container);

    termRef.current = term;
    fitRef.current = fit;
    webglTriedRef.current = false;
    webglRef.current = null;
    everConnectedRef.current = false;
    attemptRef.current = 0;

    const dataSub = term.onData((data) => {
      const ws = wsRef.current;
      if (ws?.readyState === WebSocket.OPEN) ws.send(encoder.encode(data));
    });

    // Ctrl+V 由 attachCustomKeyEventHandler 拦截后再读剪贴板，返回 false 让 xterm
    // 不把 ^V 也发给 shell（否则粘贴会在提示符里多出一个控制字符）
    const pasteFromClipboard = () => {
      if (!navigator.clipboard?.readText) return false;
      void navigator.clipboard
        .readText()
        .then((text) => {
          const ws = wsRef.current;
          if (text && ws?.readyState === WebSocket.OPEN) ws.send(encoder.encode(text));
        })
        .catch(() => {});
      return true;
    };

    term.attachCustomKeyEventHandler((ev) => {
      if (ev.type === 'keydown' && ev.ctrlKey && ev.key.toLowerCase() === 'v') {
        if (pasteFromClipboard()) {
          // 拦住浏览器默认粘贴，否则系统粘贴 + 手动发送会重复两遍
          ev.preventDefault();
          return false;
        }
      }
      return true;
    });

    if (visibleRef.current) loadWebgl();
    sendResize();
    connectRef.current();

    return () => {
      disposedRef.current = true;
      socketSeq.current += 1;
      dataSub.dispose();
      clearReconnectTimer();
      clearPingTimer();
      const ws = wsRef.current;
      wsRef.current = null;
      if (ws) {
        ws.onopen = ws.onmessage = ws.onclose = ws.onerror = null;
        try {
          ws.close(1000, 'dispose');
        } catch {
          // ignore
        }
      }
      webglRef.current = null;
      term.dispose();
      termRef.current = null;
      fitRef.current = null;
    };
  }, [containerRef, clearPingTimer, clearReconnectTimer, loadWebgl, sendResize]);

  // 可见时（切回标签页）重新 fit 并同步尺寸
  useEffect(() => {
    visibleRef.current = visible;
    if (!visible) return;
    const id = window.requestAnimationFrame(() => {
      loadWebgl();
      sendResize();
    });
    return () => window.cancelAnimationFrame(id);
  }, [visible, loadWebgl, sendResize]);

  // 容器尺寸变化（横竖屏、侧栏、键盘弹出）时防抖同步
  useEffect(() => {
    const el = containerRef.current;
    if (!el) return;
    let timer: number | null = null;
    const ro = new ResizeObserver(() => {
      if (timer != null) window.clearTimeout(timer);
      timer = window.setTimeout(() => {
        timer = null;
        sendResize();
      }, 150);
    });
    ro.observe(el);
    return () => {
      ro.disconnect();
      if (timer != null) window.clearTimeout(timer);
    };
  }, [containerRef, sendResize]);

  useEffect(() => {
    // 页面重新可见 / 网络恢复时立即补偿，不必等退避计时
    const wake = () => {
      if (document.visibilityState === 'hidden') return;
      if (disposedRef.current || exitedRef.current) return;
      const ws = wsRef.current;
      if (ws?.readyState === WebSocket.OPEN) {
        // 后台标签页的定时器会被浏览器节流，回来时补一次心跳判定
        if (Date.now() - lastSeenRef.current > IDLE_TIMEOUT_MS) {
          ws.onclose = null;
          try {
            ws.close(4000, 'heartbeat timeout');
          } catch {
            // ignore
          }
          wsRef.current = null;
          clearPingTimer();
          clearReconnectTimer();
          setStatus('disconnected');
          connectRef.current();
          return;
        }
        ws.send(JSON.stringify({ type: 'ping' }));
        sendResize();
        return;
      }
      attemptRef.current = 0;
      clearReconnectTimer();
      connectRef.current();
    };
    document.addEventListener('visibilitychange', wake);
    window.addEventListener('online', wake);
    return () => {
      document.removeEventListener('visibilitychange', wake);
      window.removeEventListener('online', wake);
    };
  }, [clearPingTimer, clearReconnectTimer, sendResize]);

  const paste = useCallback(async () => {
    const ws = wsRef.current;
    if (!ws || ws.readyState !== WebSocket.OPEN) return;
    if (!navigator.clipboard?.readText) {
      // 局域网 http 访问不是安全上下文，Chrome 不提供 clipboard API
      termRef.current?.write(
        '\r\n\x1b[33m[当前环境无法读取剪贴板，请长按终端用系统粘贴]\x1b[0m\r\n',
      );
      return;
    }
    try {
      const text = await navigator.clipboard.readText();
      if (text) ws.send(encoder.encode(text));
    } catch {
      // clipboard unavailable
    }
  }, []);

  const clear = useCallback(() => {
    termRef.current?.clear();
  }, []);

  const reconnect = useCallback(() => {
    attemptRef.current = 0;
    exitedRef.current = false;
    connect();
  }, [connect]);

  const send = useCallback((data: string) => {
    const ws = wsRef.current;
    if (!ws || ws.readyState !== WebSocket.OPEN) return;
    ws.send(encoder.encode(data));
  }, []);

  return { status, paste, clear, reconnect, sendResize, send };
}

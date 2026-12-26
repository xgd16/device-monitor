//! 终端 App：面板进程内直接开本机 PTY（不经过服务端 /ws/terminal）。
//!
//! 线程模型：
//! - `term-writer`：持 master 写端，收输入队列（键盘字节 / resize）；队列关闭即退出并关闭 PTY；
//! - `term-reader`：持 master 读端，输出喂给 [`TerminalParser`]，最多约 30fps 合帧推 UI；
//! - `term-reaper`：阻塞 wait 回收 shell，退出码回写 UI（避免僵尸进程）；
//! - 关闭：bump 代次号 + kill 进程组 + 丢弃发送端，旧线程的回调全部失效。
//!
//! 打开终端期间后台轮询 UI 更新被 `pause_background_ui` 暂停（终端快照直接走
//! `upgrade_in_event_loop` 绕过闸门）；关闭后恢复，避免隐藏页面刷新撞终端绘制。

use std::io::{Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use portable_pty::{ChildKiller, CommandBuilder, PtyPair, PtySize, native_pty_system};
use slint::{ComponentHandle, ModelRc, VecModel, Weak};

use super::{AppMeta, PanelApp};
use crate::runtime::{begin_ui_transition, pause_background_ui, resume_background_ui, sync_model, tracing_or_log};
use crate::{App, TermSpan, Terminal};

mod parser;
use parser::{TermSnapshot, TerminalParser};

/// 列数由 Slint 实测字宽后通过 `Terminal.viewport-cols` 上报（不同字体/字号下自适应，
/// 避免写死列数导致右侧裁列）；这里只保留打开瞬间的保守兜底列数。
const FALLBACK_COLS: u16 = 64;
const ROWS_KB_OPEN: u16 = 45;
const ROWS_KB_CLOSED: u16 = 72;

static VIEW_COLS: AtomicU64 = AtomicU64::new(FALLBACK_COLS as u64);

fn current_cols() -> u16 {
    VIEW_COLS.load(Ordering::SeqCst).clamp(20, 160) as u16
}

enum Input {
    Bytes(Vec<u8>),
    Resize { rows: u16, cols: u16 },
}

struct Active {
    tx: Sender<Input>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    parser: Arc<Mutex<TerminalParser>>,
    pgid: i32,
}

type SpawnedShell = (
    Sender<Input>,
    Box<dyn ChildKiller + Send + Sync>,
    Arc<Mutex<TerminalParser>>,
    i32,
    u32,
);

static ACTIVE: Mutex<Option<Active>> = Mutex::new(None);
static NEXT_GEN: AtomicU64 = AtomicU64::new(1);
static ACTIVE_GEN: AtomicU64 = AtomicU64::new(0);

fn install(app: &App, weak: Weak<App>, _demo: bool) {
    {
        let w = weak.clone();
        app.global::<Terminal>().on_open(move || open(&w));
    }
    {
        let w = weak.clone();
        app.global::<Terminal>().on_close(move || close(&w));
    }
    {
        let w = weak.clone();
        app.global::<Terminal>().on_reconnect(move || reconnect(&w));
    }
    {
        let w = weak.clone();
        app.global::<Terminal>().on_toggle_kb(move || toggle_kb(&w));
    }
    {
        let w = weak.clone();
        app.global::<Terminal>().on_scroll(move |delta: i32| scroll(&w, delta));
    }
    {
        let w = weak.clone();
        app.global::<Terminal>().on_scroll_bottom(move || scroll_bottom(&w));
    }
    {
        let w = weak.clone();
        app.global::<Terminal>().on_viewport_cols(move |cols: i32| viewport_cols(&w, cols));
    }
}

/// Slint 实测字宽后上报可容纳列数：更新全局 cols，并同步活跃会话的解析器/PtySize。
fn viewport_cols(w: &Weak<App>, cols: i32) {
    let cols = cols.clamp(20, 160) as u16;
    let prev = VIEW_COLS.swap(cols as u64, Ordering::SeqCst);
    let Some(ui) = w.upgrade() else { return };
    let g = ui.global::<Terminal>();
    let rows = if g.get_kb_open() { ROWS_KB_OPEN } else { ROWS_KB_CLOSED };
    g.set_cols(cols as i32);
    g.set_rows(rows as i32);
    if prev == cols as u64 {
        return;
    }
    tracing_or_log(&format!("终端 App 网格 → {cols} 列 × {rows} 行"));
    let active_info = {
        let slot = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
        slot.as_ref().map(|a| (a.parser.clone(), a.tx.clone()))
    };
    if let Some((parser, tx)) = active_info {
        let snap = {
            let mut p = parser.lock().unwrap_or_else(|e| e.into_inner());
            p.resize(rows as usize, cols as usize);
            p.snapshot()
        };
        apply_snapshot(&ui, snap);
        let _ = tx.send(Input::Resize { rows, cols });
    }
}

fn open(w: &Weak<App>) {
    let Some(ui) = w.upgrade() else { return };
    if ui.global::<Terminal>().get_visible() {
        return;
    }
    stop_session();
    {
        let g = ui.global::<Terminal>();
        g.set_visible(true);
        g.set_kb_open(true);
        g.set_cols(current_cols() as i32);
        g.set_rows(ROWS_KB_OPEN as i32);
        g.set_status("starting".into());
        g.set_status_text("启动中…".into());
        g.set_error("".into());
    }
    reset_view(&ui);
    crate::keyboard::reset(&ui, crate::keyboard::Variant::Terminal);
    tracing_or_log("终端 App → 打开");
    pause_background_ui();
    begin_ui_transition(w);
    start_session(w, ROWS_KB_OPEN, current_cols());
}

fn close(w: &Weak<App>) {
    let Some(ui) = w.upgrade() else { return };
    let g = ui.global::<Terminal>();
    if !g.get_visible() {
        return;
    }
    g.set_visible(false);
    g.set_status("idle".into());
    g.set_status_text("未启动".into());
    g.set_cursor_visible(false);
    crate::keyboard::cancel(&ui);
    stop_session();
    tracing_or_log("终端 App → 关闭");
    // 恢复后台更新并复用 560ms 闸门等待关闭动画结束，结束后补一拍 tick
    resume_background_ui(w);
}

/// 统一 App 接口入口（注册表只引用这一项）。
pub(super) static APP: TerminalApp = TerminalApp;

pub(crate) struct TerminalApp;

impl PanelApp for TerminalApp {
    fn meta(&self) -> AppMeta {
        AppMeta::new("terminal", "终端", "本机 Shell · root PTY", "terminal")
    }

    fn init(&self, app: &App, weak: Weak<App>, demo: bool) {
        install(app, weak, demo);
    }

    fn is_open(&self, ui: &App) -> bool {
        ui.global::<Terminal>().get_visible()
    }

    fn open(&self, ui: &App) {
        ui.global::<Terminal>().invoke_open();
    }

    fn force_close(&self, ui: &App) {
        if ui.global::<Terminal>().get_visible() {
            close(&ui.as_weak());
        }
    }

    fn on_soft_key(&self, ui: &App, key: &str, ctrl: bool, alt: bool, shift: bool) -> bool {
        let g = ui.global::<Terminal>();
        if !g.get_visible() || !g.get_kb_open() {
            return false;
        }
        if key == "Hide" {
            toggle_kb(&ui.as_weak());
            return true;
        }
        if g.get_status() != "running" {
            return false;
        }
        keyboard_key(&ui.as_weak(), key, ctrl, alt, shift);
        true
    }

    fn on_hardware_key(&self, ui: &App, text: &str, ctrl: bool, alt: bool) {
        hardware_key(&ui.as_weak(), text, ctrl, alt);
    }
}

fn reconnect(w: &Weak<App>) {
    let Some(ui) = w.upgrade() else { return };
    if !ui.global::<Terminal>().get_visible() {
        return;
    }
    let rows = if ui.global::<Terminal>().get_kb_open() { ROWS_KB_OPEN } else { ROWS_KB_CLOSED };
    crate::keyboard::cancel(&ui);
    stop_session();
    reset_view(&ui);
    {
        let g = ui.global::<Terminal>();
        g.set_cols(current_cols() as i32);
        g.set_rows(rows as i32);
        g.set_status("starting".into());
        g.set_status_text("启动中…".into());
        g.set_error("".into());
    }
    tracing_or_log("终端 App → 重开 shell");
    start_session(w, rows, current_cols());
}

fn reset_view(ui: &App) {
    let g = ui.global::<Terminal>();
    g.set_runs(ModelRc::new(VecModel::from(Vec::<TermSpan>::new())));
    g.set_cursor_row(-1);
    g.set_cursor_col(-1);
    g.set_cursor_visible(false);
    g.set_scrolled(false);
    g.set_new_output(false);
    g.set_scroll_info("".into());
    g.set_error("".into());
}

fn start_session(w: &Weak<App>, rows: u16, cols: u16) {
    stop_session();
    let generation = NEXT_GEN.fetch_add(1, Ordering::SeqCst);
    ACTIVE_GEN.store(generation, Ordering::SeqCst);
    match spawn_shell(w, rows, cols, generation) {
        Ok((tx, killer, parser, pgid, pid)) => {
            {
                let mut slot = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
                *slot = Some(Active { tx, killer, parser, pgid });
            }
            if let Some(ui) = w.upgrade() {
                let g = ui.global::<Terminal>();
                g.set_status("running".into());
                g.set_status_text("运行中".into());
                g.set_error("".into());
            }
            tracing_or_log(&format!("终端 App → root shell 已启动 pid={pid}"));
        }
        Err(e) => {
            ACTIVE_GEN.store(0, Ordering::SeqCst);
            tracing_or_log(&format!("终端 App → 启动失败：{e}"));
            if let Some(ui) = w.upgrade() {
                let g = ui.global::<Terminal>();
                g.set_status("error".into());
                g.set_status_text("启动失败".into());
                g.set_error(e.into());
            }
        }
    }
}

fn home_dir() -> String {
    std::env::var("HOME").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/root".to_string())
}

fn choose_shell() -> (String, bool) {
    let env_shell = std::env::var("SHELL").ok().filter(|s| !s.is_empty());
    let shell = env_shell
        .or_else(|| Some("/bin/bash".to_string()).filter(|s| std::path::Path::new(s).exists()))
        .unwrap_or_else(|| "/bin/sh".to_string());
    let login = shell.ends_with("/bash") || shell.ends_with("/zsh") || shell == "bash" || shell == "zsh";
    (shell, login)
}

fn spawn_shell(w: &Weak<App>, rows: u16, cols: u16, generation: u64) -> Result<SpawnedShell, String> {
    let pty_system = native_pty_system();
    let PtyPair { slave, master } = pty_system
        .openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })
        .map_err(|e| format!("openpty 失败：{e}"))?;

    let (shell, login_arg) = choose_shell();
    let home = home_dir();
    let mut cmd = CommandBuilder::new(&shell);
    if login_arg {
        cmd.arg("-l");
    }
    cmd.cwd(&home);
    cmd.env("HOME", &home);
    if std::env::var_os("USER").is_none() {
        cmd.env("USER", "root");
        cmd.env("LOGNAME", "root");
    }
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    let lang = std::env::var("LANG")
        .ok()
        .filter(|s| s.to_ascii_lowercase().contains("utf-8") || s.to_ascii_lowercase().contains("utf8"));
    cmd.env("LANG", lang.unwrap_or_else(|| "C.UTF-8".to_string()));
    let cur_path = std::env::var("PATH").unwrap_or_default();
    let defaults = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";
    let path = if cur_path.is_empty() {
        defaults.to_string()
    } else if cur_path.contains("/usr/bin") {
        cur_path
    } else {
        format!("{cur_path}:{defaults}")
    };
    cmd.env("PATH", path);

    let mut child = slave.spawn_command(cmd).map_err(|e| format!("启动 shell 失败：{e}"))?;
    drop(slave);
    let pid = child.process_id().unwrap_or(0);
    let pgid = master.process_group_leader().unwrap_or(pid as i32);
    let killer = child.clone_killer();
    let mut reader = master.try_clone_reader().map_err(|e| format!("获取 PTY 读端失败：{e}"))?;
    let mut writer = master.take_writer().map_err(|e| format!("获取 PTY 写端失败：{e}"))?;

    let (tx, rx) = mpsc::channel::<Input>();
    let parser = Arc::new(Mutex::new(TerminalParser::new(rows as usize, cols as usize)));

    // ── writer：持 master + 写端，处理输入字节与 resize ──
    std::thread::Builder::new()
        .name("term-writer".into())
        .spawn(move || {
            while let Ok(msg) = rx.recv() {
                match msg {
                    Input::Bytes(bytes) => {
                        if writer.write_all(&bytes).and_then(|_| writer.flush()).is_err() {
                            break;
                        }
                    }
                    Input::Resize { rows, cols } => {
                        let _ = master.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 });
                    }
                }
            }
            // 关闭写端并释放 master（子进程收到 HUP；读线程随之退出）
            drop(writer);
            drop(master);
        })
        .map_err(|e| format!("启动 writer 线程失败：{e}"))?;

    // ── reader：PTY 输出 → 解析器 → 合帧推 UI ──
    let w_reader = w.clone();
    let parser_reader = parser.clone();
    let tx_reader = tx.clone();
    std::thread::Builder::new()
        .name("term-reader".into())
        .spawn(move || {
            let mut buf = [0u8; 16384];
            let mut last_push = Instant::now() - Duration::from_millis(100);
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        let responses = {
                            let mut p = parser_reader.lock().unwrap_or_else(|e| e.into_inner());
                            p.feed(&buf[..n])
                        };
                        if !responses.is_empty() {
                            let _ = tx_reader.send(Input::Bytes(responses));
                        }
                        // 约 30fps 合帧：高输出时阻塞在读端形成自然背压
                        let elapsed = last_push.elapsed();
                        if elapsed < Duration::from_millis(33) {
                            std::thread::sleep(Duration::from_millis(33) - elapsed);
                        }
                        last_push = Instant::now();
                        if ACTIVE_GEN.load(Ordering::SeqCst) == generation {
                            let snap = {
                                let p = parser_reader.lock().unwrap_or_else(|e| e.into_inner());
                                p.snapshot()
                            };
                            push_snapshot(&w_reader, generation, snap);
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            if ACTIVE_GEN.load(Ordering::SeqCst) == generation {
                let snap = {
                    let p = parser_reader.lock().unwrap_or_else(|e| e.into_inner());
                    p.snapshot()
                };
                push_snapshot(&w_reader, generation, snap);
            }
        })
        .map_err(|e| format!("启动 reader 线程失败：{e}"))?;

    // ── reaper：回收 shell 并回报退出码 ──
    let w_reaper = w.clone();
    std::thread::Builder::new()
        .name("term-reaper".into())
        .spawn(move || {
            let code = match child.wait() {
                Ok(status) => status.exit_code() as i32,
                Err(_) => -1,
            };
            if ACTIVE_GEN.load(Ordering::SeqCst) != generation {
                return;
            }
            tracing_or_log(&format!("终端 App → shell 已退出 code={code}"));
            let _ = w_reaper.upgrade_in_event_loop(move |ui| {
                if ACTIVE_GEN.load(Ordering::SeqCst) != generation {
                    return;
                }
                let g = ui.global::<Terminal>();
                g.set_status("exited".into());
                g.set_status_text(format!("已退出 · {code}").into());
                g.set_cursor_visible(false);
                crate::keyboard::cancel(&ui);
            });
        })
        .map_err(|e| format!("启动 reaper 线程失败：{e}"))?;

    Ok((tx, killer, parser, pgid, pid))
}

fn stop_session() {
    ACTIVE_GEN.store(0, Ordering::SeqCst);
    let active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(mut active) = active {
        // 先结束整个进程组（shell + vim/htop 等前台/后台作业），再关闭通道让 writer 释放 PTY
        if active.pgid > 1 {
            unsafe {
                libc::kill(-active.pgid, libc::SIGHUP);
                libc::kill(-active.pgid, libc::SIGKILL);
            }
        }
        let _ = active.killer.kill();
        drop(active.tx);
    }
}

fn push_snapshot(w: &Weak<App>, generation: u64, snap: TermSnapshot) {
    let _ = w.upgrade_in_event_loop(move |ui| {
        if ACTIVE_GEN.load(Ordering::SeqCst) != generation || !ui.global::<Terminal>().get_visible() {
            return;
        }
        apply_snapshot(&ui, snap);
    });
}

fn apply_snapshot(ui: &App, snap: TermSnapshot) {
    let g = ui.global::<Terminal>();
    g.set_runs(sync_model(g.get_runs(), snap.runs));
    g.set_cursor_row(snap.cursor_row);
    g.set_cursor_col(snap.cursor_col);
    g.set_cursor_visible(snap.cursor_visible);
    g.set_scrolled(snap.scrolled);
    g.set_new_output(snap.new_output);
    g.set_scroll_info(snap.scroll_info.into());
}

fn toggle_kb(w: &Weak<App>) {
    let Some(ui) = w.upgrade() else { return };
    let g = ui.global::<Terminal>();
    let open = !g.get_kb_open();
    g.set_kb_open(open);
    if !open {
        crate::keyboard::cancel(&ui);
    }
    let rows = if open { ROWS_KB_OPEN } else { ROWS_KB_CLOSED };
    let cols = current_cols();
    g.set_rows(rows as i32);
    g.set_cols(cols as i32);
    let parser = {
        let slot = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
        slot.as_ref().map(|a| (a.parser.clone(), a.tx.clone()))
    };
    if let Some((parser, tx)) = parser {
        let snap = {
            let mut p = parser.lock().unwrap_or_else(|e| e.into_inner());
            p.resize(rows as usize, cols as usize);
            p.snapshot()
        };
        apply_snapshot(&ui, snap);
        let _ = tx.send(Input::Resize { rows, cols });
    }
    tracing_or_log(&format!("终端 App 键盘 → {}", if open { "展开" } else { "收起" }));
}

fn scroll(w: &Weak<App>, delta: i32) {
    let Some(ui) = w.upgrade() else { return };
    let parser = {
        let slot = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
        slot.as_ref().map(|a| a.parser.clone())
    };
    let Some(parser) = parser else { return };
    let snap = {
        let mut p = parser.lock().unwrap_or_else(|e| e.into_inner());
        p.scroll_view(delta);
        p.snapshot()
    };
    apply_snapshot(&ui, snap);
}

fn scroll_bottom(w: &Weak<App>) {
    let Some(ui) = w.upgrade() else { return };
    let parser = {
        let slot = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
        slot.as_ref().map(|a| a.parser.clone())
    };
    let Some(parser) = parser else { return };
    let snap = {
        let mut p = parser.lock().unwrap_or_else(|e| e.into_inner());
        p.scroll_bottom();
        p.snapshot()
    };
    apply_snapshot(&ui, snap);
}

fn app_cursor_keys() -> bool {
    let parser = {
        let slot = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
        slot.as_ref().map(|a| a.parser.clone())
    };
    parser.map(|p| p.lock().unwrap_or_else(|e| e.into_inner()).app_cursor_keys()).unwrap_or(false)
}

fn queue_bytes(bytes: Vec<u8>) {
    if bytes.is_empty() {
        return;
    }
    let tx = {
        let slot = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
        slot.as_ref().map(|a| a.tx.clone())
    };
    if let Some(tx) = tx {
        let _ = tx.send(Input::Bytes(bytes));
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct KeyMods {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

impl KeyMods {
    fn any(&self) -> bool {
        self.ctrl || self.alt || self.shift
    }

    /// xterm 修饰参数：1 + Shift(1) + Alt(2) + Ctrl(4)
    fn xterm_param(&self) -> u8 {
        1 + self.shift as u8 + (self.alt as u8) * 2 + (self.ctrl as u8) * 4
    }

    fn prefix_alt(&self, mut bytes: Vec<u8>) -> Vec<u8> {
        if self.alt && !bytes.is_empty() {
            let mut out = Vec::with_capacity(bytes.len() + 1);
            out.push(0x1b);
            out.append(&mut bytes);
            out
        } else {
            bytes
        }
    }
}

fn ctrl_byte(ch: char) -> Option<u8> {
    let c = ch.to_ascii_lowercase();
    match c {
        'a'..='z' => Some((c as u8) - b'a' + 1),
        '@' | ' ' => Some(0x00),
        '[' => Some(0x1b),
        '\\' => Some(0x1c),
        ']' => Some(0x1d),
        '^' => Some(0x1e),
        '_' => Some(0x1f),
        '?' => Some(0x7f),
        _ => None,
    }
}

fn encode_key(key: &str, mods: KeyMods, app_cursor: bool) -> Vec<u8> {
    let m = mods.xterm_param();
    match key {
        "Space" => {
            let base = if mods.ctrl { vec![0x00] } else { vec![b' '] };
            mods.prefix_alt(base)
        }
        "Enter" => mods.prefix_alt(vec![b'\r']),
        "Tab" => {
            if mods.shift {
                mods.prefix_alt(b"\x1b[Z".to_vec())
            } else {
                mods.prefix_alt(vec![b'\t'])
            }
        }
        "Backspace" => {
            let base = if mods.ctrl { vec![0x08] } else { vec![0x7f] };
            mods.prefix_alt(base)
        }
        "Esc" => vec![0x1b],
        "Up" | "Down" | "Right" | "Left" => {
            let suffix = match key {
                "Up" => 'A',
                "Down" => 'B',
                "Right" => 'C',
                _ => 'D',
            };
            if mods.any() {
                format!("\x1b[1;{m}{suffix}").into_bytes()
            } else if app_cursor {
                vec![0x1b, b'O', suffix as u8]
            } else {
                vec![0x1b, b'[', suffix as u8]
            }
        }
        "Home" | "End" => {
            let suffix = if key == "Home" { 'H' } else { 'F' };
            if mods.any() { format!("\x1b[1;{m}{suffix}").into_bytes() } else { vec![0x1b, b'[', suffix as u8] }
        }
        "Insert" | "Delete" | "PgUp" | "PgDn" => {
            let n = match key {
                "Insert" => 2,
                "Delete" => 3,
                "PgUp" => 5,
                _ => 6,
            };
            if mods.any() { format!("\x1b[{n};{m}~").into_bytes() } else { format!("\x1b[{n}~").into_bytes() }
        }
        "F1" | "F2" | "F3" | "F4" => {
            let suffix = match key {
                "F1" => 'P',
                "F2" => 'Q',
                "F3" => 'R',
                _ => 'S',
            };
            if mods.any() { format!("\x1b[1;{m}{suffix}").into_bytes() } else { vec![0x1b, b'O', suffix as u8] }
        }
        "F5" | "F6" | "F7" | "F8" | "F9" | "F10" | "F11" | "F12" => {
            let n = match key {
                "F5" => 15,
                "F6" => 17,
                "F7" => 18,
                "F8" => 19,
                "F9" => 20,
                "F10" => 21,
                "F11" => 23,
                _ => 24,
            };
            if mods.any() { format!("\x1b[{n};{m}~").into_bytes() } else { format!("\x1b[{n}~").into_bytes() }
        }
        other => {
            let mut chars = other.chars();
            if let (Some(ch), None) = (chars.next(), chars.next()) {
                let mut out = if mods.ctrl {
                    if let Some(b) = ctrl_byte(ch) {
                        vec![b]
                    } else {
                        let mut buf = [0u8; 4];
                        ch.encode_utf8(&mut buf).as_bytes().to_vec()
                    }
                } else {
                    let mut buf = [0u8; 4];
                    ch.encode_utf8(&mut buf).as_bytes().to_vec()
                };
                if mods.alt {
                    out.insert(0, 0x1b);
                }
                out
            } else {
                mods.prefix_alt(other.as_bytes().to_vec())
            }
        }
    }
}

/// 公共键盘（`keyboard.rs`）派发过来的终端语义键：按键名 + 修饰键状态。
fn keyboard_key(w: &Weak<App>, key: &str, ctrl: bool, alt: bool, shift: bool) {
    let Some(ui) = w.upgrade() else { return };
    if ui.global::<Terminal>().get_status() != "running" {
        return;
    }
    let bytes = encode_key(key, KeyMods { ctrl, alt, shift }, app_cursor_keys());
    queue_bytes(bytes);
}

fn hardware_key(w: &Weak<App>, text: &str, ctrl: bool, alt: bool) {
    let Some(ui) = w.upgrade() else { return };
    let g = ui.global::<Terminal>();
    if !g.get_visible() || g.get_status() != "running" {
        return;
    }
    let app_cursor = app_cursor_keys();
    let mods = KeyMods { ctrl, alt, shift: false };
    let bytes = match text {
        "\u{8}" => encode_key("Backspace", mods, app_cursor),
        "\u{9}" => encode_key("Tab", mods, app_cursor),
        "\u{a}" | "\r" => encode_key("Enter", mods, app_cursor),
        "\u{1b}" => encode_key("Esc", mods, app_cursor),
        "\u{7f}" => encode_key("Delete", mods, app_cursor),
        "\u{f700}" => encode_key("Up", mods, app_cursor),
        "\u{f701}" => encode_key("Down", mods, app_cursor),
        "\u{f702}" => encode_key("Left", mods, app_cursor),
        "\u{f703}" => encode_key("Right", mods, app_cursor),
        other => encode_key(other, mods, app_cursor),
    };
    queue_bytes(bytes);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enc(key: &str, ctrl: bool, alt: bool, shift: bool) -> Vec<u8> {
        encode_key(key, KeyMods { ctrl, alt, shift }, false)
    }

    #[test]
    fn plain_and_modified_chars() {
        assert_eq!(enc("a", false, false, false), b"a");
        assert_eq!(enc("A", false, false, false), b"A");
        assert_eq!(enc("c", true, false, false), vec![0x03]);
        assert_eq!(enc("C", true, false, false), vec![0x03]);
        assert_eq!(enc("x", false, true, false), b"\x1bx");
        assert_eq!(enc("@", true, false, false), vec![0x00]);
        assert_eq!(enc("?", true, false, false), vec![0x7f]);
    }

    #[test]
    fn space_enter_backspace_tab() {
        assert_eq!(enc("Space", false, false, false), b" ");
        assert_eq!(enc("Space", true, false, false), vec![0x00]);
        assert_eq!(enc("Space", false, true, false), b"\x1b ");
        assert_eq!(enc("Enter", false, false, false), b"\r");
        assert_eq!(enc("Enter", false, true, false), b"\x1b\r");
        assert_eq!(enc("Backspace", false, false, false), vec![0x7f]);
        assert_eq!(enc("Backspace", true, false, false), vec![0x08]);
        assert_eq!(enc("Backspace", false, true, false), vec![0x1b, 0x7f]);
        assert_eq!(enc("Tab", false, false, false), b"\t");
        assert_eq!(enc("Tab", false, false, true), b"\x1b[Z");
    }

    #[test]
    fn arrows_with_modifiers() {
        assert_eq!(enc("Left", false, false, false), b"\x1b[D");
        assert_eq!(enc("Left", true, false, false), b"\x1b[1;5D");
        assert_eq!(enc("Right", false, true, false), b"\x1b[1;3C");
        assert_eq!(enc("Up", true, true, false), b"\x1b[1;7A");
        assert_eq!(enc("Down", false, false, true), b"\x1b[1;2B");
        let app = encode_key("Left", KeyMods::default(), true);
        assert_eq!(app, b"\x1bOD");
    }

    #[test]
    fn nav_and_function_keys() {
        assert_eq!(enc("Home", false, false, false), b"\x1b[H");
        assert_eq!(enc("End", false, false, true), b"\x1b[1;2F");
        assert_eq!(enc("PgUp", false, false, false), b"\x1b[5~");
        assert_eq!(enc("PgDn", true, false, false), b"\x1b[6;5~");
        assert_eq!(enc("Delete", false, false, false), b"\x1b[3~");
        assert_eq!(enc("Delete", false, true, false), b"\x1b[3;3~");
        assert_eq!(enc("F1", false, false, false), b"\x1bOP");
        assert_eq!(enc("F1", true, false, false), b"\x1b[1;5P");
        assert_eq!(enc("F5", false, false, false), b"\x1b[15~");
        assert_eq!(enc("F12", false, false, true), b"\x1b[24;2~");
    }
}

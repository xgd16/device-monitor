//! 公共自绘键盘控制器（终端 / WiFi 密码框 / 后续其它输入共用）。
//!
//! 设计：
//! - 布局数据驱动：Rust 侧定义 `terminal` / `password` 两套变体的按键坐标与字符表，
//!   通过 `Keypad.keys` 下发；Slint `Keyboard` 组件只负责渲染，没有任何按键逻辑。
//! - 整块键盘一个 TouchArea，原始指针坐标回到这里统一做命中、滑出取消、长按弹层拖选；
//! - 长按（约 350ms）：退格/Delete/方向键进入连发（55ms/次），可带出候选的字符键弹出
//!   数字/符号候选层，Shift 长按切换大写锁定；
//! - 修饰键：Shift 单点一次大写、Caps Lock 持续大写；Ctrl / Alt 粘滞可叠加，使用后自动复位；
//! - 按下瞬间调用 `haptic::tap()`（12ms / 20% 轻震，同一套实现）；
//! - 只对使用方派发语义事件：终端交给 `terminal::keyboard_key` 编码进 PTY，WiFi 交给
//!   `wifi::keyboard_*` 更新密码串。

use std::cell::RefCell;
use std::sync::Mutex;
use std::time::Duration;

use slint::{ComponentHandle, ModelRc, SharedString, Timer, TimerMode, VecModel, Weak};

use crate::haptic;
use crate::runtime::sync_model;
use crate::{App, KbPopupItem, KeyCap, Keypad, Terminal, Wifi};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Variant {
    Terminal,
    Password,
    /// 文件管理输入 / 查找 / 编辑器共享键盘（主题化，含方向键/换行/收起）
    Input,
}

#[derive(Clone, Copy, Debug, Default)]
struct Mods {
    ctrl: bool,
    alt: bool,
    shift: bool,
}

#[derive(Clone, Copy, Debug)]
struct KeyDef {
    uid: i32,
    id: &'static str,
    label: &'static str,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    /// 0 普通字符键 / 1 特殊键 / 2 强调或层切换键
    kind: i32,
    alternates: &'static [&'static str],
}

impl KeyDef {
    fn is_char(&self) -> bool {
        self.id.chars().count() == 1
    }

    fn repeatable(&self) -> bool {
        matches!(self.id, "Backspace" | "Delete" | "Left" | "Right" | "Up" | "Down")
    }
}

type RowSpec = (f32, &'static str, &'static str, i32, &'static [&'static str]);
const NONE: &[&str] = &[];

struct Press {
    seq: u64,
    key: KeyDef,
    mods: Mods,
    cancelled: bool,
    long_fired: bool,
    popup: Option<PopupState>,
}

struct PopupState {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    item_w: f32,
    gap: f32,
    pad: f32,
    items: Vec<&'static str>,
    selected: i32,
}

struct State {
    variant: Variant,
    layer: usize,
    shift: bool,
    caps: bool,
    ctrl: bool,
    alt: bool,
    press: Option<Press>,
    seq: u64,
    layout: Vec<KeyDef>,
}

static STATE: Mutex<State> = Mutex::new(State {
    variant: Variant::Terminal,
    layer: 0,
    shift: false,
    caps: false,
    ctrl: false,
    alt: false,
    press: None,
    seq: 0,
    layout: Vec::new(),
});

thread_local! {
    static REPEAT_TIMER: RefCell<Timer> = RefCell::new(Timer::default());
}

const LONG_PRESS: Duration = Duration::from_millis(350);
const REPEAT_INTERVAL: Duration = Duration::from_millis(55);

fn lock_state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn stop_repeat_timer() {
    REPEAT_TIMER.with(|t| t.borrow().stop());
}

fn start_repeat_timer(w: &Weak<App>, seq: u64) {
    let w = w.clone();
    REPEAT_TIMER.with(|t| {
        let timer = t.borrow();
        timer.start(TimerMode::Repeated, REPEAT_INTERVAL, move || {
            on_repeat_tick(&w, seq);
        });
    });
}

/// 注册公共键盘指针回调（在 main 启动时调用一次）。
pub fn init(app: &App, weak: Weak<App>) {
    {
        let w = weak.clone();
        app.global::<Keypad>().on_pointer_down(move |x: f32, y: f32| on_down(&w, x, y));
    }
    {
        let w = weak.clone();
        app.global::<Keypad>().on_pointer_move(move |x: f32, y: f32| on_move(&w, x, y));
    }
    {
        let w = weak.clone();
        app.global::<Keypad>().on_pointer_up(move |x: f32, y: f32| on_up(&w, x, y));
    }
    {
        let w = weak.clone();
        app.global::<Keypad>().on_pointer_cancel(move || on_cancel(&w));
    }
}

/// 打开某个场景的键盘：重置修饰键/层/弹出层，并按变体下发全新布局。
pub fn reset(ui: &App, variant: Variant) {
    stop_repeat_timer();
    let layout = build_layout(variant, 0);
    {
        let mut st = lock_state();
        st.variant = variant;
        st.layer = 0;
        st.shift = false;
        st.caps = false;
        st.ctrl = false;
        st.alt = false;
        st.press = None;
        st.seq = st.seq.wrapping_add(1);
        st.layout = layout;
    }
    let g = ui.global::<Keypad>();
    g.set_variant(match variant {
        Variant::Terminal => 0,
        Variant::Password => 1,
        Variant::Input => 2,
    });
    g.set_pressed_uid(-1);
    g.set_popup_visible(false);
    g.set_popup_items(ModelRc::new(VecModel::from(Vec::<KbPopupItem>::new())));
    build_keys(ui);
}

/// 收起/关闭键盘或切到不可用状态时中止当前按压与定时器（不改修饰键/层）。
pub fn cancel(ui: &App) {
    stop_repeat_timer();
    {
        let mut st = lock_state();
        st.press = None;
        st.seq = st.seq.wrapping_add(1);
    }
    let g = ui.global::<Keypad>();
    g.set_pressed_uid(-1);
    g.set_popup_visible(false);
}

fn build_keys(ui: &App) {
    let (keys, variant) = {
        let st = lock_state();
        let keys: Vec<KeyCap> = st
            .layout
            .iter()
            .map(|k| {
                let active = match k.id {
                    "Ctrl" => st.ctrl,
                    "Alt" => st.alt,
                    "Shift" => st.shift || st.caps,
                    "Fn" => st.layer == 3,
                    _ => false,
                };
                let label: SharedString = if k.id == "Shift" {
                    if st.caps { "大写锁".into() } else { "Shift".into() }
                } else if k.is_char()
                    && let Some(ch) = k.id.chars().next()
                    && ch.is_ascii_alphabetic()
                    && (st.caps ^ st.shift)
                {
                    ch.to_ascii_uppercase().to_string().into()
                } else {
                    k.label.into()
                };
                KeyCap {
                    uid: k.uid,
                    id: k.id.into(),
                    label,
                    x: k.x,
                    y: k.y,
                    w: k.w,
                    h: k.h,
                    kind: k.kind,
                    active,
                }
            })
            .collect();
        (keys, st.variant)
    };
    let g = ui.global::<Keypad>();
    g.set_variant(match variant {
        Variant::Terminal => 0,
        Variant::Password => 1,
        Variant::Input => 2,
    });
    g.set_keys(sync_model(g.get_keys(), keys));
}

fn hit_key(layout: &[KeyDef], x: f32, y: f32) -> Option<KeyDef> {
    layout.iter().rev().find(|k| x >= k.x && x <= k.x + k.w && y >= k.y && y <= k.y + k.h).cloned()
}

fn resolve_char(ch: &str, caps: bool, shift: bool) -> String {
    let mut chars = ch.chars();
    if let (Some(c), None) = (chars.next(), chars.next())
        && c.is_ascii_alphabetic()
        && (caps ^ shift)
    {
        return c.to_ascii_uppercase().to_string();
    }
    ch.to_string()
}

fn on_down(w: &Weak<App>, x: f32, y: f32) {
    let Some(ui) = w.upgrade() else { return };
    let mut repeat_action: Option<(&'static str, Mods)> = None;
    let mut long_seq: Option<u64> = None;
    let mut keys_dirty = false;
    let pressed_uid = {
        let mut st = lock_state();
        if st.press.is_some() {
            return;
        }
        let Some(key) = hit_key(&st.layout, x, y) else { return };
        st.seq = st.seq.wrapping_add(1);
        let seq = st.seq;
        let repeatable = key.repeatable();
        let has_popup = !repeatable && key.id != "Shift" && !key.alternates.is_empty();
        let mods = Mods { ctrl: st.ctrl, alt: st.alt, shift: st.shift };
        let is_shift = key.id == "Shift";
        st.press = Some(Press { seq, key, mods, cancelled: false, long_fired: false, popup: None });
        // 连发键按下即发送首个事件（不等抬手），同时消耗粘滞修饰键；后续连发沿用快照
        if repeatable {
            keys_dirty = st.ctrl || st.alt || st.shift;
            st.ctrl = false;
            st.alt = false;
            st.shift = false;
            repeat_action = Some((key.id, mods));
        }
        if repeatable || has_popup || is_shift {
            long_seq = Some(seq);
        }
        key.uid
    };
    haptic::tap();
    ui.global::<Keypad>().set_pressed_uid(pressed_uid);
    if keys_dirty {
        build_keys(&ui);
    }
    if let Some((id, mods)) = repeat_action {
        dispatch(w, id, mods);
    }
    if let Some(seq) = long_seq {
        let w2 = w.clone();
        Timer::single_shot(LONG_PRESS, move || on_long_press(&w2, seq));
    }
}

fn on_long_press(w: &Weak<App>, seq: u64) {
    let (key, mods, variant) = {
        let st = lock_state();
        let Some(p) = st.press.as_ref() else { return };
        if p.seq != seq || p.cancelled || p.long_fired {
            return;
        }
        (p.key, p.mods, st.variant)
    };
    if key.repeatable() {
        {
            let mut st = lock_state();
            let Some(p) = st.press.as_mut() else { return };
            if p.seq != seq || p.cancelled || p.long_fired {
                return;
            }
            p.long_fired = true;
        }
        dispatch(w, key.id, mods);
        start_repeat_timer(w, seq);
    } else if key.id == "Shift" {
        let Some(ui) = w.upgrade() else { return };
        {
            let mut st = lock_state();
            let Some(p) = st.press.as_mut() else { return };
            if p.seq != seq || p.cancelled || p.long_fired {
                return;
            }
            p.long_fired = true;
            st.caps = !st.caps;
            st.shift = false;
        }
        build_keys(&ui);
    } else if !key.alternates.is_empty() {
        let popup = PopupState::new(variant, &key);
        let (props, items) = {
            let mut st = lock_state();
            let Some(p) = st.press.as_mut() else { return };
            if p.seq != seq || p.cancelled || p.long_fired {
                return;
            }
            p.long_fired = true;
            let props = (popup.x, popup.y, popup.w, popup.h);
            let items = popup_items_model(&popup);
            p.popup = Some(popup);
            (props, items)
        };
        if let Some(ui) = w.upgrade() {
            let g = ui.global::<Keypad>();
            g.set_popup_x(props.0);
            g.set_popup_y(props.1);
            g.set_popup_w(props.2);
            g.set_popup_h(props.3);
            g.set_popup_items(sync_model(g.get_popup_items(), items));
            g.set_popup_visible(true);
        }
    }
}

fn on_repeat_tick(w: &Weak<App>, seq: u64) {
    let action = {
        let st = lock_state();
        st.press.as_ref().and_then(|p| {
            if p.seq == seq && !p.cancelled && p.long_fired && p.key.repeatable() {
                Some((p.key.id, p.mods))
            } else {
                None
            }
        })
    };
    if let Some((id, mods)) = action {
        dispatch(w, id, mods);
    }
}

fn on_move(w: &Weak<App>, x: f32, y: f32) {
    enum Upd {
        None,
        Popup(Vec<KbPopupItem>),
        Cancel,
    }
    let mut upd = Upd::None;
    let mut stop_repeat = false;
    {
        let mut st = lock_state();
        let Some(p) = st.press.as_mut() else { return };
        if p.cancelled {
            return;
        }
        let kx = p.key.x;
        let ky = p.key.y;
        let kw = p.key.w;
        let kh = p.key.h;
        if let Some(popup) = p.popup.as_mut() {
            let margin = 8.0;
            let x1 = kx.min(popup.x) - margin;
            let x2 = (kx + kw).max(popup.x + popup.w) + margin;
            let y1 = ky.min(popup.y) - margin;
            let y2 = (ky + kh).max(popup.y + popup.h) + margin;
            if x < x1 || x > x2 || y < y1 || y > y2 {
                p.cancelled = true;
                p.popup = None;
                upd = Upd::Cancel;
                stop_repeat = true;
            } else {
                let mut idx = popup.selected;
                let ix = x - popup.x - popup.pad;
                let iy = y - popup.y;
                if ix >= 0.0 && ix <= popup.w - popup.pad * 2.0 && iy >= 4.0 && iy <= popup.h - 4.0 {
                    let step = popup.item_w + popup.gap;
                    idx = ((ix / step).floor() as i32).clamp(0, popup.items.len() as i32 - 1);
                }
                if idx != popup.selected {
                    popup.selected = idx;
                    upd = Upd::Popup(popup_items_model(popup));
                }
            }
        } else if x < kx || x > kx + kw || y < ky || y > ky + kh {
            p.cancelled = true;
            upd = Upd::Cancel;
            stop_repeat = true;
        }
    }
    if stop_repeat {
        stop_repeat_timer();
    }
    let Some(ui) = w.upgrade() else { return };
    match upd {
        Upd::None => {}
        Upd::Cancel => {
            let g = ui.global::<Keypad>();
            g.set_pressed_uid(-1);
            g.set_popup_visible(false);
        }
        Upd::Popup(items) => {
            let g = ui.global::<Keypad>();
            g.set_popup_items(sync_model(g.get_popup_items(), items));
        }
    }
}

fn on_up(w: &Weak<App>, x: f32, y: f32) {
    on_move(w, x, y);
    enum Out {
        None,
        Emit(String, Mods),
        Hide,
    }
    let mut out = Out::None;
    let mut keys_dirty = false;
    {
        let mut st = lock_state();
        let Some(p) = st.press.take() else { return };
        st.seq = st.seq.wrapping_add(1);
        if !p.cancelled {
            if let Some(popup) = &p.popup {
                if p.long_fired
                    && popup.selected >= 0
                    && let Some(ch) = popup.items.get(popup.selected as usize).copied()
                {
                    let id = resolve_char(ch, st.caps, p.mods.shift);
                    out = Out::Emit(id, p.mods);
                    st.ctrl = false;
                    st.alt = false;
                    st.shift = false;
                    keys_dirty = true;
                }
            } else if p.long_fired {
                // 连发键已发送；Shift 长按已切换大写锁定
            } else if p.key.repeatable() {
                // 首个按键事件已在按下时发送
            } else {
                match p.key.id {
                    "Ctrl" => {
                        st.ctrl = !st.ctrl;
                        keys_dirty = true;
                    }
                    "Alt" => {
                        st.alt = !st.alt;
                        keys_dirty = true;
                    }
                    "Shift" => {
                        st.shift = !st.shift;
                        keys_dirty = true;
                    }
                    "Fn" => {
                        st.layer = if st.layer == 3 { 0 } else { 3 };
                        st.shift = false;
                        st.layout = build_layout(st.variant, st.layer);
                        keys_dirty = true;
                    }
                    "Hide" => {
                        st.ctrl = false;
                        st.alt = false;
                        st.shift = false;
                        keys_dirty = true;
                        if st.variant == Variant::Input {
                            out = Out::Emit("Hide".to_string(), p.mods);
                        } else {
                            out = Out::Hide;
                        }
                    }
                    id if id.starts_with("Layer:") => {
                        if let Ok(n) = id[6..].parse::<usize>() {
                            let max_layer = if st.variant == Variant::Terminal { 3 } else { 2 };
                            st.layer = n.min(max_layer);
                            st.shift = false;
                            st.layout = build_layout(st.variant, st.layer);
                            keys_dirty = true;
                        }
                    }
                    _ => {
                        let id = if p.key.is_char() {
                            resolve_char(p.key.id, st.caps, st.shift)
                        } else {
                            p.key.id.to_string()
                        };
                        let mods = Mods { ctrl: st.ctrl, alt: st.alt, shift: st.shift };
                        out = Out::Emit(id, mods);
                        st.ctrl = false;
                        st.alt = false;
                        st.shift = false;
                        keys_dirty = true;
                    }
                }
            }
        }
    }
    stop_repeat_timer();
    if let Some(ui) = w.upgrade() {
        let g = ui.global::<Keypad>();
        g.set_pressed_uid(-1);
        g.set_popup_visible(false);
        if keys_dirty {
            build_keys(&ui);
        }
    }
    match out {
        Out::None => {}
        Out::Emit(id, mods) => dispatch(w, &id, mods),
        Out::Hide => crate::terminal::toggle_kb(w),
    }
}

fn on_cancel(w: &Weak<App>) {
    stop_repeat_timer();
    {
        let mut st = lock_state();
        st.press = None;
        st.seq = st.seq.wrapping_add(1);
    }
    if let Some(ui) = w.upgrade() {
        let g = ui.global::<Keypad>();
        g.set_pressed_uid(-1);
        g.set_popup_visible(false);
    }
}

fn dispatch(w: &Weak<App>, id: &str, mods: Mods) {
    let Some(ui) = w.upgrade() else { return };
    // 文件管理 input 变体：字符/特殊键注入原生 TextInput（见 files.rs::keyboard_key）
    if ui.global::<Keypad>().get_variant() == 2 {
        crate::files::keyboard_key(w, id);
        return;
    }
    if id == "Hide" {
        if ui.global::<Terminal>().get_visible() && ui.global::<Terminal>().get_kb_open() {
            crate::terminal::toggle_kb(w);
        }
        return;
    }
    let wifi_pass = ui.global::<Wifi>().get_visible()
        && ui.global::<Wifi>().get_pass_view()
        && !ui.global::<Wifi>().get_connecting();
    if wifi_pass {
        match id {
            "Backspace" => crate::wifi::keyboard_backspace(w),
            "Clear" => crate::wifi::keyboard_clear(w),
            "Space" => crate::wifi::keyboard_char(w, " "),
            _ if id.chars().count() == 1 => crate::wifi::keyboard_char(w, id),
            _ => {}
        }
        return;
    }
    let terminal_ready = ui.global::<Terminal>().get_visible()
        && ui.global::<Terminal>().get_kb_open()
        && ui.global::<Terminal>().get_status() == "running";
    if terminal_ready {
        crate::terminal::keyboard_key(w, id, mods.ctrl, mods.alt, mods.shift);
    }
}

impl PopupState {
    fn new(variant: Variant, key: &KeyDef) -> Self {
        let (item_w, h, pad, gap) = match variant {
            Variant::Terminal => (44.0, 48.0, 4.0, 4.0),
            Variant::Password => (38.0, 46.0, 4.0, 4.0),
            Variant::Input => (42.0, 48.0, 4.0, 4.0),
        };
        let count = key.alternates.len();
        let w = pad * 2.0 + count as f32 * item_w + count.saturating_sub(1) as f32 * gap;
        let vw = match variant {
            Variant::Terminal => 540.0,
            Variant::Password => 460.0,
            Variant::Input => 540.0,
        };
        let margin = 4.0;
        let x = (key.x + key.w / 2.0 - w / 2.0).clamp(margin, (vw - margin - w).max(margin));
        let mut y = key.y - h - 6.0;
        if y < 4.0 {
            y = key.y + key.h + 6.0;
        }
        Self { x, y, w, h, item_w, gap, pad, items: key.alternates.to_vec(), selected: 0 }
    }
}

fn popup_items_model(popup: &PopupState) -> Vec<KbPopupItem> {
    popup
        .items
        .iter()
        .enumerate()
        .map(|(i, text)| KbPopupItem {
            text: (*text).into(),
            x: popup.pad + i as f32 * (popup.item_w + popup.gap),
            w: popup.item_w,
            active: popup.selected == i as i32,
        })
        .collect()
}

// ────────────────────────── 布局定义 ──────────────────────────

fn add_row(out: &mut Vec<KeyDef>, x: f32, y: f32, total_w: f32, h: f32, spacing: f32, row: &[RowSpec]) {
    if row.is_empty() {
        return;
    }
    let gaps = spacing * row.len().saturating_sub(1) as f32;
    let avail = total_w - gaps;
    let units: f32 = row.iter().map(|r| r.0).sum();
    let mut cur = x;
    for (stretch, id, label, kind, alternates) in row {
        let w = avail * stretch / units;
        out.push(KeyDef { uid: out.len() as i32, id, label, x: cur, y, w, h, kind: *kind, alternates });
        cur += w + spacing;
    }
}

fn build_layout(variant: Variant, layer: usize) -> Vec<KeyDef> {
    let mut keys = Vec::new();
    match variant {
        Variant::Terminal => build_terminal(&mut keys, layer.min(3)),
        Variant::Password => build_password(&mut keys, layer.min(2)),
        Variant::Input => build_input(&mut keys, layer.min(2)),
    }
    keys
}

fn build_terminal(keys: &mut Vec<KeyDef>, layer: usize) {
    const X: f32 = 6.0;
    const W: f32 = 528.0;
    const MAIN_H: f32 = 64.0;
    const SP: f32 = 4.0;
    let grid = RowGrid { x: X, y0: 58.0, step: 72.0, w: W, h: MAIN_H, spacing: SP };

    // 顶排：终端常用控制键 + 导航
    add_row(
        keys,
        X,
        8.0,
        W,
        40.0,
        SP,
        &[
            (1.0, "Esc", "Esc", 1, NONE),
            (1.0, "Ctrl", "Ctrl", 1, NONE),
            (1.0, "Alt", "Alt", 1, NONE),
            (1.0, "Tab", "Tab", 1, NONE),
            (1.0, "Left", "←", 1, NONE),
            (1.0, "Up", "↑", 1, NONE),
            (1.0, "Down", "↓", 1, NONE),
            (1.0, "Right", "→", 1, NONE),
            (1.0, "Home", "Home", 1, NONE),
            (1.0, "End", "End", 1, NONE),
        ],
    );

    match layer {
        0 => {
            add_letter_rows(keys, &grid);
            add_row(
                keys,
                X,
                274.0,
                W,
                MAIN_H,
                SP,
                &[
                    (1.4, "Layer:1", "123", 2, NONE),
                    (1.0, ".", ".", 0, &["?", "!"]),
                    (1.0, "-", "-", 0, &["_", "="]),
                    (3.2, "Space", "空格", 0, NONE),
                    (1.0, "/", "/", 0, &["\\", "|"]),
                    (1.8, "Enter", "回车", 1, NONE),
                ],
            );
        }
        1 => {
            add_symbol_rows(keys, &grid, 1);
            add_row(
                keys,
                X,
                274.0,
                W,
                MAIN_H,
                SP,
                &[
                    (1.4, "Layer:0", "ABC", 2, NONE),
                    (1.4, "Layer:2", "符号", 2, NONE),
                    (3.2, "Space", "空格", 0, NONE),
                    (1.8, "Backspace", "退格", 1, NONE),
                    (2.2, "Enter", "回车", 1, NONE),
                ],
            );
        }
        2 => {
            add_symbol_rows(keys, &grid, 2);
            add_row(
                keys,
                X,
                274.0,
                W,
                MAIN_H,
                SP,
                &[
                    (1.4, "Layer:0", "ABC", 2, NONE),
                    (1.4, "Layer:1", "123", 2, NONE),
                    (3.2, "Space", "空格", 0, NONE),
                    (1.8, "Backspace", "退格", 1, NONE),
                    (2.2, "Enter", "回车", 1, NONE),
                ],
            );
        }
        _ => {
            // Fn 层：F1–F12 + 常用导航，底部保留 ABC/123/空格/退格/回车
            add_row(
                keys,
                X,
                58.0,
                W,
                MAIN_H,
                SP,
                &[
                    (1.0, "F1", "F1", 0, NONE),
                    (1.0, "F2", "F2", 0, NONE),
                    (1.0, "F3", "F3", 0, NONE),
                    (1.0, "F4", "F4", 0, NONE),
                    (1.0, "F5", "F5", 0, NONE),
                    (1.0, "F6", "F6", 0, NONE),
                ],
            );
            add_row(
                keys,
                X,
                130.0,
                W,
                MAIN_H,
                SP,
                &[
                    (1.0, "F7", "F7", 0, NONE),
                    (1.0, "F8", "F8", 0, NONE),
                    (1.0, "F9", "F9", 0, NONE),
                    (1.0, "F10", "F10", 0, NONE),
                    (1.0, "F11", "F11", 0, NONE),
                    (1.0, "F12", "F12", 0, NONE),
                ],
            );
            add_row(
                keys,
                X,
                202.0,
                W,
                MAIN_H,
                SP,
                &[
                    (1.0, "Home", "Home", 1, NONE),
                    (1.0, "End", "End", 1, NONE),
                    (1.0, "PgUp", "PgUp", 1, NONE),
                    (1.0, "PgDn", "PgDn", 1, NONE),
                    (1.0, "Delete", "Del", 1, NONE),
                    (1.0, "Esc", "Esc", 1, NONE),
                ],
            );
            add_row(
                keys,
                X,
                274.0,
                W,
                MAIN_H,
                SP,
                &[
                    (1.4, "Layer:0", "ABC", 2, NONE),
                    (1.4, "Layer:1", "123", 2, NONE),
                    (3.2, "Space", "空格", 0, NONE),
                    (1.8, "Backspace", "退格", 1, NONE),
                    (2.2, "Enter", "回车", 1, NONE),
                ],
            );
        }
    }

    // 第二排快捷条（利用键盘区底部原有空白）：导航 + 层切换 + 常用符号 + 收起
    add_row(
        keys,
        X,
        344.0,
        W,
        44.0,
        SP,
        &[
            (1.0, "PgUp", "PgUp", 1, NONE),
            (1.0, "PgDn", "PgDn", 1, NONE),
            (1.0, "Delete", "Del", 1, NONE),
            (1.0, "Fn", "Fn", 1, NONE),
            (1.0, "|", "|", 0, &["!"]),
            (1.0, "~", "~", 0, &["`"]),
            (1.0, "`", "`", 0, &["~"]),
            (1.0, "\\", "\\", 0, &["/", "|"]),
            (1.0, "_", "_", 0, &["-"]),
            (1.0, "Hide", "收起", 1, NONE),
        ],
    );
}

fn build_password(keys: &mut Vec<KeyDef>, layer: usize) {
    const X: f32 = 0.0;
    const W: f32 = 460.0;
    const H: f32 = 52.0;
    const SP: f32 = 6.0;
    const Y0: f32 = 0.0;
    const STEP: f32 = 58.0;
    let grid = RowGrid { x: X, y0: Y0, step: STEP, w: W, h: H, spacing: SP };

    match layer {
        0 => {
            add_letter_rows(keys, &grid);
            add_row(
                keys,
                X,
                Y0 + 3.0 * STEP,
                W,
                H,
                SP,
                &[
                    (1.2, "Layer:1", "123", 2, NONE),
                    (1.0, ".", ".", 0, &["?", "!"]),
                    (1.0, "-", "-", 0, &["_", "="]),
                    (3.0, "Space", "空格", 0, NONE),
                    (1.0, "/", "/", 0, &["\\", "|"]),
                    (1.4, "Clear", "清空", 1, NONE),
                ],
            );
        }
        1 => {
            add_symbol_rows(keys, &grid, 1);
            add_row(
                keys,
                X,
                Y0 + 3.0 * STEP,
                W,
                H,
                SP,
                &[
                    (1.2, "Layer:0", "ABC", 2, NONE),
                    (1.2, "Layer:2", "符号", 2, NONE),
                    (2.5, "Space", "空格", 0, NONE),
                    (1.7, "Backspace", "退格", 1, NONE),
                    (1.2, "Clear", "清空", 1, NONE),
                ],
            );
        }
        _ => {
            add_symbol_rows(keys, &grid, 2);
            add_row(
                keys,
                X,
                Y0 + 3.0 * STEP,
                W,
                H,
                SP,
                &[
                    (1.2, "Layer:0", "ABC", 2, NONE),
                    (1.2, "Layer:1", "123", 2, NONE),
                    (2.5, "Space", "空格", 0, NONE),
                    (1.7, "Backspace", "退格", 1, NONE),
                    (1.2, "Clear", "清空", 1, NONE),
                ],
            );
        }
    }
}

/// 文件管理共享键盘（405px 高 / 540 宽）：顶排辅助键 + 三行字母 + 底排功能键。
fn build_input(keys: &mut Vec<KeyDef>, layer: usize) {
    const X: f32 = 6.0;
    const W: f32 = 528.0;
    const H: f32 = 62.0;
    const SP: f32 = 4.0;
    let grid = RowGrid { x: X, y0: 64.0, step: 72.0, w: W, h: H, spacing: SP };

    add_row(
        keys,
        X,
        8.0,
        W,
        44.0,
        SP,
        &[
            (1.0, "Tab", "Tab", 1, NONE),
            (1.0, "Left", "←", 1, NONE),
            (1.0, "Right", "→", 1, NONE),
            (1.3, "Clear", "清空", 1, NONE),
            (1.0, "Hide", "收起", 1, NONE),
        ],
    );

    let bottom = |keys: &mut Vec<KeyDef>, first_label: &'static str, first_id: &'static str| {
        add_row(
            keys,
            X,
            grid.y0 + 3.0 * grid.step,
            W,
            H,
            SP,
            &[
                (1.3, first_id, first_label, 2, NONE),
                (1.0, ".", ".", 0, NONE),
                (1.0, "_", "_", 0, NONE),
                (1.0, "-", "-", 0, NONE),
                (2.3, "Space", "空格", 0, NONE),
                (1.0, "/", "/", 0, NONE),
                (1.5, "Enter", "换行", 1, NONE),
            ],
        );
    };

    match layer {
        0 => {
            add_letter_rows(keys, &grid);
            bottom(keys, "123", "Layer:1");
        }
        1 => {
            add_row(
                keys,
                X,
                grid.y0,
                W,
                H,
                SP,
                &[
                    (1.0, "1", "1", 0, NONE),
                    (1.0, "2", "2", 0, NONE),
                    (1.0, "3", "3", 0, NONE),
                    (1.0, "4", "4", 0, NONE),
                    (1.0, "5", "5", 0, NONE),
                    (1.0, "6", "6", 0, NONE),
                    (1.0, "7", "7", 0, NONE),
                    (1.0, "8", "8", 0, NONE),
                    (1.0, "9", "9", 0, NONE),
                    (1.0, "0", "0", 0, NONE),
                ],
            );
            add_row(
                keys,
                X,
                grid.y0 + grid.step,
                W,
                H,
                SP,
                &[
                    (1.0, "+", "+", 0, NONE),
                    (1.0, "-", "-", 0, NONE),
                    (1.0, "_", "_", 0, NONE),
                    (1.0, "=", "=", 0, NONE),
                    (1.0, "(", "(", 0, NONE),
                    (1.0, ")", ")", 0, NONE),
                    (1.0, "[", "[", 0, NONE),
                    (1.0, "]", "]", 0, NONE),
                    (1.0, "@", "@", 0, NONE),
                    (1.0, "#", "#", 0, NONE),
                ],
            );
            add_row(
                keys,
                X,
                grid.y0 + 2.0 * grid.step,
                W,
                H,
                SP,
                &[
                    (1.3, "Layer:2", "符号", 2, NONE),
                    (1.0, ":", ":", 0, NONE),
                    (1.0, ";", ";", 0, NONE),
                    (1.0, "'", "'", 0, NONE),
                    (1.0, "\"", "\"", 0, NONE),
                    (1.0, "<", "<", 0, NONE),
                    (1.0, ">", ">", 0, NONE),
                    (1.0, ",", ",", 0, NONE),
                    (1.0, ".", ".", 0, NONE),
                    (1.7, "Backspace", "退格", 1, NONE),
                ],
            );
            bottom(keys, "ABC", "Layer:0");
        }
        _ => {
            add_row(
                keys,
                X,
                grid.y0,
                W,
                H,
                SP,
                &[
                    (1.0, "!", "!", 0, NONE),
                    (1.0, "@", "@", 0, NONE),
                    (1.0, "#", "#", 0, NONE),
                    (1.0, "$", "$", 0, NONE),
                    (1.0, "%", "%", 0, NONE),
                    (1.0, "^", "^", 0, NONE),
                    (1.0, "&", "&", 0, NONE),
                    (1.0, "*", "*", 0, NONE),
                    (1.0, "(", "(", 0, NONE),
                    (1.0, ")", ")", 0, NONE),
                ],
            );
            add_row(
                keys,
                X,
                grid.y0 + grid.step,
                W,
                H,
                SP,
                &[
                    (1.0, "_", "_", 0, NONE),
                    (1.0, "-", "-", 0, NONE),
                    (1.0, "+", "+", 0, NONE),
                    (1.0, "=", "=", 0, NONE),
                    (1.0, "{", "{", 0, NONE),
                    (1.0, "}", "}", 0, NONE),
                    (1.0, "[", "[", 0, NONE),
                    (1.0, "]", "]", 0, NONE),
                    (1.0, "|", "|", 0, NONE),
                    (1.0, "\\", "\\", 0, NONE),
                ],
            );
            add_row(
                keys,
                X,
                grid.y0 + 2.0 * grid.step,
                W,
                H,
                SP,
                &[
                    (1.3, "Layer:1", "123", 2, NONE),
                    (1.0, ":", ":", 0, NONE),
                    (1.0, ";", ";", 0, NONE),
                    (1.0, "'", "'", 0, NONE),
                    (1.0, "\"", "\"", 0, NONE),
                    (1.0, "~", "~", 0, NONE),
                    (1.0, "`", "`", 0, NONE),
                    (1.0, ",", ",", 0, NONE),
                    (1.0, "?", "?", 0, NONE),
                    (1.7, "Backspace", "退格", 1, NONE),
                ],
            );
            bottom(keys, "ABC", "Layer:0");
        }
    }
}

struct RowGrid {
    x: f32,
    y0: f32,
    step: f32,
    w: f32,
    h: f32,
    spacing: f32,
}

fn add_letter_rows(keys: &mut Vec<KeyDef>, g: &RowGrid) {
    add_row(
        keys,
        g.x,
        g.y0,
        g.w,
        g.h,
        g.spacing,
        &[
            (1.0, "q", "q", 0, &["1"]),
            (1.0, "w", "w", 0, &["2"]),
            (1.0, "e", "e", 0, &["3"]),
            (1.0, "r", "r", 0, &["4"]),
            (1.0, "t", "t", 0, &["5"]),
            (1.0, "y", "y", 0, &["6"]),
            (1.0, "u", "u", 0, &["7"]),
            (1.0, "i", "i", 0, &["8"]),
            (1.0, "o", "o", 0, &["9"]),
            (1.0, "p", "p", 0, &["0"]),
        ],
    );
    add_row(
        keys,
        g.x,
        g.y0 + g.step,
        g.w,
        g.h,
        g.spacing,
        &[
            (1.0, "a", "a", 0, &["@"]),
            (1.0, "s", "s", 0, &["#"]),
            (1.0, "d", "d", 0, &["$"]),
            (1.0, "f", "f", 0, &["%"]),
            (1.0, "g", "g", 0, &["&"]),
            (1.0, "h", "h", 0, &["*"]),
            (1.0, "j", "j", 0, &["("]),
            (1.0, "k", "k", 0, &[")"]),
            (1.0, "l", "l", 0, &["?"]),
            (1.0, ";", ";", 0, &[":"]),
        ],
    );
    add_row(
        keys,
        g.x,
        g.y0 + 2.0 * g.step,
        g.w,
        g.h,
        g.spacing,
        &[
            (1.4, "Shift", "Shift", 1, NONE),
            (1.0, "z", "z", 0, &["{"]),
            (1.0, "x", "x", 0, &["}"]),
            (1.0, "c", "c", 0, &["["]),
            (1.0, "v", "v", 0, &["]"]),
            (1.0, "b", "b", 0, &["<"]),
            (1.0, "n", "n", 0, &[">"]),
            (1.0, "m", "m", 0, &[","]),
            (1.6, "Backspace", "退格", 1, NONE),
        ],
    );
}

fn add_symbol_rows(keys: &mut Vec<KeyDef>, g: &RowGrid, layer: usize) {
    if layer == 1 {
        add_row(
            keys,
            g.x,
            g.y0,
            g.w,
            g.h,
            g.spacing,
            &[
                (1.0, "1", "1", 0, &["!"]),
                (1.0, "2", "2", 0, &["@"]),
                (1.0, "3", "3", 0, &["#"]),
                (1.0, "4", "4", 0, &["$"]),
                (1.0, "5", "5", 0, &["%"]),
                (1.0, "6", "6", 0, &["^"]),
                (1.0, "7", "7", 0, &["&"]),
                (1.0, "8", "8", 0, &["*"]),
                (1.0, "9", "9", 0, &["("]),
                (1.0, "0", "0", 0, &[")"]),
            ],
        );
        add_row(
            keys,
            g.x,
            g.y0 + g.step,
            g.w,
            g.h,
            g.spacing,
            &[
                (1.0, "-", "-", 0, &["_"]),
                (1.0, "_", "_", 0, &["-"]),
                (1.0, "=", "=", 0, &["+"]),
                (1.0, "+", "+", 0, &["="]),
                (1.0, "/", "/", 0, &["\\", "|"]),
                (1.0, "\\", "\\", 0, &["/", "|"]),
                (1.0, "|", "|", 0, &["!"]),
                (1.0, "~", "~", 0, &["`"]),
                (1.0, "`", "`", 0, &["~"]),
                (1.0, "^", "^", 0, &["~"]),
            ],
        );
        add_row(
            keys,
            g.x,
            g.y0 + 2.0 * g.step,
            g.w,
            g.h,
            g.spacing,
            &[
                (1.0, "!", "!", 0, &["|"]),
                (1.0, "@", "@", 0, &["~"]),
                (1.0, "#", "#", 0, &["/"]),
                (1.0, "$", "$", 0, &["_"]),
                (1.0, "%", "%", 0, &["-"]),
                (1.0, "&", "&", 0, &["+"]),
                (1.0, "*", "*", 0, &["="]),
                (1.0, "(", "(", 0, &["["]),
                (1.0, ")", ")", 0, &["]"]),
                (1.0, "?", "?", 0, &["!"]),
            ],
        );
    } else {
        add_row(
            keys,
            g.x,
            g.y0,
            g.w,
            g.h,
            g.spacing,
            &[
                (1.0, "[", "[", 0, &["{"]),
                (1.0, "]", "]", 0, &["}"]),
                (1.0, "{", "{", 0, &["["]),
                (1.0, "}", "}", 0, &["]"]),
                (1.0, "<", "<", 0, &[","]),
                (1.0, ">", ">", 0, &["."]),
                (1.0, ":", ":", 0, &[";"]),
                (1.0, ";", ";", 0, &[":"]),
                (1.0, "'", "'", 0, &["\""]),
                (1.0, "\"", "\"", 0, &["'"]),
            ],
        );
        add_row(
            keys,
            g.x,
            g.y0 + g.step,
            g.w,
            g.h,
            g.spacing,
            &[
                (1.0, ",", ",", 0, &["<"]),
                (1.0, ".", ".", 0, &["?", "!"]),
                (1.0, "?", "?", 0, &["!"]),
                (1.0, "!", "!", 0, &["?"]),
                (1.0, "@", "@", 0, &["~"]),
                (1.0, "#", "#", 0, &["/"]),
                (1.0, "$", "$", 0, &["_"]),
                (1.0, "%", "%", 0, &["-"]),
                (1.0, "^", "^", 0, &["~"]),
                (1.0, "&", "&", 0, &["+"]),
            ],
        );
        add_row(
            keys,
            g.x,
            g.y0 + 2.0 * g.step,
            g.w,
            g.h,
            g.spacing,
            &[
                (1.0, "*", "*", 0, &["="]),
                (1.0, "(", "(", 0, &["["]),
                (1.0, ")", ")", 0, &["]"]),
                (1.0, "-", "-", 0, &["_"]),
                (1.0, "_", "_", 0, &["-"]),
                (1.0, "=", "=", 0, &["+"]),
                (1.0, "+", "+", 0, &["="]),
                (1.0, "~", "~", 0, &["`"]),
                (1.0, "`", "`", 0, &["~"]),
                (1.0, "\\", "\\", 0, &["/", "|"]),
            ],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check_bounds(keys: &[KeyDef], w: f32, h: f32) {
        for k in keys {
            assert!(k.x >= 0.0 && k.y >= 0.0, "key {} out of bounds: {:?}", k.id, (k.x, k.y));
            assert!(
                k.x + k.w <= w + 0.01 && k.y + k.h <= h + 0.01,
                "key {} overflows: {:?}",
                k.id,
                (k.x + k.w, k.y + k.h)
            );
        }
    }

    #[test]
    fn terminal_layouts_fit_keyboard_area() {
        for layer in 0..=3 {
            let keys = build_layout(Variant::Terminal, layer);
            assert!(keys.len() >= 35, "terminal layer {layer} has too few keys: {}", keys.len());
            check_bounds(&keys, 540.0, 405.0);
        }
        let letters = build_layout(Variant::Terminal, 0);
        for id in ["Esc", "Ctrl", "Alt", "Tab", "Home", "End", "PgUp", "PgDn", "Delete", "Fn", "Hide"] {
            assert!(letters.iter().any(|k| k.id == id), "missing terminal key {id}");
        }
    }

    #[test]
    fn password_layouts_fit_keyboard_area() {
        for layer in 0..=2 {
            let keys = build_layout(Variant::Password, layer);
            assert!(keys.len() >= 35, "password layer {layer} has too few keys: {}", keys.len());
            check_bounds(&keys, 460.0, 226.0);
        }
    }

    #[test]
    fn input_layouts_fit_keyboard_area() {
        for layer in 0..=2 {
            let keys = build_layout(Variant::Input, layer);
            assert!(keys.len() >= 30, "input layer {layer} has too few keys: {}", keys.len());
            check_bounds(&keys, 540.0, 405.0);
        }
        let keys = build_layout(Variant::Input, 0);
        for id in ["Tab", "Left", "Right", "Clear", "Hide", "Space", "Enter", "Backspace", "Shift", "Layer:1"] {
            assert!(keys.iter().any(|k| k.id == id), "missing input key {id}");
        }
        let digits = build_layout(Variant::Input, 1);
        assert!(digits.iter().any(|k| k.id == "7"));
        for id in ["Backspace", "Layer:2", "Layer:0"] {
            assert!(digits.iter().any(|k| k.id == id), "missing input layer1 key {id}");
        }
    }

    #[test]
    fn popup_stays_inside_keyboard() {
        for variant in [Variant::Terminal, Variant::Password, Variant::Input] {
            let (w, h) = match variant {
                Variant::Terminal | Variant::Input => (540.0, 405.0),
                Variant::Password => (460.0, 226.0),
            };
            let max_layer = if variant == Variant::Terminal { 3 } else { 2 };
            for layer in 0..=max_layer {
                for k in build_layout(variant, layer) {
                    if k.alternates.is_empty() {
                        continue;
                    }
                    let p = PopupState::new(variant, &k);
                    assert!(p.x >= 4.0 && p.x + p.w <= w - 4.0 + 0.01, "popup x overflow for {}", k.id);
                    assert!(p.y >= 0.0 && p.y + p.h <= h + 0.01, "popup y overflow for {}", k.id);
                }
            }
        }
    }

    #[test]
    fn caps_and_shift_resolve_letters() {
        assert_eq!(resolve_char("a", false, false), "a");
        assert_eq!(resolve_char("a", false, true), "A");
        assert_eq!(resolve_char("a", true, false), "A");
        assert_eq!(resolve_char("a", true, true), "a");
        assert_eq!(resolve_char(".", true, true), ".");
    }
}

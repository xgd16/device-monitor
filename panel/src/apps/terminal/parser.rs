//! 终端仿真核心：VT100/xterm 常用子集解析 + 字符网格 + 滚动历史 + 渲染段生成。
//!
//! 只做面板需要的子集（无外部依赖）：
//! - 增量 UTF-8、CR/LF/BS/TAB、自动换行、宽字符占两列；
//! - CSI 光标移动/定位/擦除/插删/滚动区域/保存恢复；
//! - SGR（粗体/暗色/斜体/下划线/反显、16/256/真彩色）；
//! - 主/备用屏幕、光标显隐、应用光标键、DEC Special Graphics 线框字符；
//! - OSC/DCS/APC 等序列安全跳过；DA / DSR / 窗口尺寸查询自动回写响应；
//! - 主屏 1000 行环形历史；快照只输出「同色连续文本段」，避免逐格建 Slint 控件。

use std::collections::VecDeque;

use slint::Color;

use crate::TermSpan;

const MAX_HISTORY: usize = 1000;

const BOLD: u8 = 1;
const DIM: u8 = 2;
const ITALIC: u8 = 4;
const UNDERLINE: u8 = 8;
const INVERSE: u8 = 16;

const FG_DEFAULT: (u8, u8, u8) = (0xD4, 0xD4, 0xD4);
const BG_DEFAULT: (u8, u8, u8) = (0x1E, 0x1E, 0x1E);

const PALETTE: [(u8, u8, u8); 16] = [
    (0x00, 0x00, 0x00),
    (0xCD, 0x31, 0x31),
    (0x0D, 0xBC, 0x79),
    (0xE5, 0xE5, 0x10),
    (0x24, 0x72, 0xC8),
    (0xBC, 0x3F, 0xBC),
    (0x11, 0xA8, 0xCD),
    (0xE5, 0xE5, 0xE5),
    (0x66, 0x66, 0x66),
    (0xF1, 0x4C, 0x4C),
    (0x23, 0xD1, 0x8B),
    (0xF5, 0xF2, 0x43),
    (0x3B, 0x8E, 0xEA),
    (0xD6, 0x70, 0xD6),
    (0x29, 0xB8, 0xDB),
    (0xFF, 0xFF, 0xFF),
];

const CUBE_LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TermColor {
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Attr {
    fg: TermColor,
    bg: TermColor,
    flags: u8,
}

impl Default for Attr {
    fn default() -> Self {
        Attr { fg: TermColor::Default, bg: TermColor::Default, flags: 0 }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Cell {
    ch: char,
    fg: TermColor,
    bg: TermColor,
    flags: u8,
    /// 宽字符的第二列占位（不渲染）
    cont: bool,
}

impl Default for Cell {
    fn default() -> Self {
        Cell { ch: ' ', fg: TermColor::Default, bg: TermColor::Default, flags: 0, cont: false }
    }
}

impl Cell {
    fn is_blank_default(self) -> bool {
        !self.cont
            && self.ch == ' '
            && self.fg == TermColor::Default
            && self.bg == TermColor::Default
            && self.flags == 0
    }
}

fn blank_row(cols: usize) -> Vec<Cell> {
    vec![Cell::default(); cols]
}

#[derive(Clone)]
struct Screen {
    cells: Vec<Vec<Cell>>,
    row: usize,
    col: usize,
    saved: Option<(usize, usize, Attr)>,
    top: usize,
    bottom: usize,
    pending: bool,
}

impl Screen {
    fn new(rows: usize, cols: usize) -> Self {
        Screen {
            cells: vec![blank_row(cols); rows],
            row: 0,
            col: 0,
            saved: None,
            top: 0,
            bottom: rows.saturating_sub(1),
            pending: false,
        }
    }

    fn clear(&mut self, cols: usize) {
        for line in &mut self.cells {
            line.clear();
            line.resize(cols, Cell::default());
        }
    }
}

#[derive(Clone, Copy)]
enum ParseState {
    Ground,
    Escape,
    Csi,
    Charset(u8),
    Osc { esc: bool },
    StringSkip { esc: bool },
}

#[derive(Default)]
struct Utf8Decoder {
    buf: [u8; 4],
    len: usize,
    need: usize,
}

impl Utf8Decoder {
    fn reset(&mut self) {
        self.len = 0;
        self.need = 0;
    }

    fn feed(&mut self, b: u8) -> Option<char> {
        if self.need == 0 {
            let need = match b {
                0xC2..=0xDF => 1,
                0xE0..=0xEF => 2,
                0xF0..=0xF4 => 3,
                _ => return None,
            };
            self.buf[0] = b;
            self.len = 1;
            self.need = need;
            return None;
        }
        if b & 0xC0 != 0x80 {
            self.reset();
            return None;
        }
        self.buf[self.len] = b;
        self.len += 1;
        if self.len == self.need + 1 {
            let out = std::str::from_utf8(&self.buf[..self.len]).ok().and_then(|s| s.chars().next());
            self.reset();
            return Some(out.unwrap_or('\u{FFFD}'));
        }
        None
    }
}

pub struct TermSnapshot {
    pub runs: Vec<TermSpan>,
    pub cursor_row: i32,
    pub cursor_col: i32,
    pub cursor_visible: bool,
    pub scrolled: bool,
    pub new_output: bool,
    pub scroll_info: String,
}

pub struct TerminalParser {
    cols: usize,
    rows: usize,
    main: Screen,
    alt: Option<Screen>,
    alt_active: bool,
    history: VecDeque<Vec<Cell>>,
    view_offset: usize,
    new_output: bool,
    attr: Attr,
    cursor_visible: bool,
    autowrap: bool,
    app_cursor_keys: bool,
    insert_mode: bool,
    g0_special: bool,
    g1_special: bool,
    use_g1: bool,
    last_printed: Option<char>,
    utf8: Utf8Decoder,
    state: ParseState,
    csi_buf: String,
    responses: Vec<u8>,
}

impl TerminalParser {
    pub fn new(rows: usize, cols: usize) -> Self {
        let rows = rows.max(2);
        let cols = cols.max(2);
        TerminalParser {
            cols,
            rows,
            main: Screen::new(rows, cols),
            alt: None,
            alt_active: false,
            history: VecDeque::new(),
            view_offset: 0,
            new_output: false,
            attr: Attr::default(),
            cursor_visible: true,
            autowrap: true,
            app_cursor_keys: false,
            insert_mode: false,
            g0_special: false,
            g1_special: false,
            use_g1: false,
            last_printed: None,
            utf8: Utf8Decoder::default(),
            state: ParseState::Ground,
            csi_buf: String::new(),
            responses: Vec::new(),
        }
    }

    pub fn app_cursor_keys(&self) -> bool {
        self.app_cursor_keys
    }

    /// 喂入 PTY 输出；返回需要写回 PTY 的查询响应（DA/DSR 等）。
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.responses.clear();
        for &b in bytes {
            self.feed_byte(b);
        }
        std::mem::take(&mut self.responses)
    }

    fn feed_byte(&mut self, b: u8) {
        match self.state {
            ParseState::Ground => {
                if b < 0x80 {
                    self.utf8.reset();
                    if b == 0x1B {
                        self.state = ParseState::Escape;
                    } else if b < 0x20 {
                        self.execute_control(b);
                    } else if b != 0x7F {
                        self.print_char(b as char);
                    }
                } else if let Some(ch) = self.utf8.feed(b) {
                    self.print_char(ch);
                }
            }
            ParseState::Escape => {
                self.utf8.reset();
                self.state = ParseState::Ground;
                match b {
                    b'[' => {
                        self.csi_buf.clear();
                        self.state = ParseState::Csi;
                    }
                    b']' => self.state = ParseState::Osc { esc: false },
                    b'P' | b'_' | b'^' | b'X' => self.state = ParseState::StringSkip { esc: false },
                    b'(' => self.state = ParseState::Charset(0),
                    b')' => self.state = ParseState::Charset(1),
                    b'7' => self.save_cursor(),
                    b'8' => self.restore_cursor(),
                    b'D' => self.line_feed(),
                    b'E' => {
                        self.screen_mut().col = 0;
                        self.line_feed();
                    }
                    b'M' => self.reverse_index(),
                    b'c' => self.reset_all(),
                    _ => {}
                }
            }
            ParseState::Csi => {
                if b == 0x1B {
                    self.state = ParseState::Escape;
                } else if b == 0x18 || b == 0x1A {
                    self.state = ParseState::Ground;
                } else if (0x30..=0x3F).contains(&b) {
                    if self.csi_buf.len() < 96 {
                        self.csi_buf.push(b as char);
                    }
                } else if (0x40..=0x7E).contains(&b) {
                    let raw = std::mem::take(&mut self.csi_buf);
                    self.state = ParseState::Ground;
                    self.handle_csi(&raw, b);
                }
                // 0x20..=0x2F 中间字节与其它控制字节忽略
            }
            ParseState::Charset(kind) => {
                self.utf8.reset();
                let special = b == b'0';
                if kind == 0 {
                    self.g0_special = special;
                } else {
                    self.g1_special = special;
                }
                self.state = ParseState::Ground;
            }
            ParseState::Osc { esc } => {
                if b == 0x07 || (esc && b == b'\\') {
                    self.state = ParseState::Ground;
                } else {
                    self.state = ParseState::Osc { esc: b == 0x1B };
                }
            }
            ParseState::StringSkip { esc } => {
                if esc && b == b'\\' {
                    self.state = ParseState::Ground;
                } else {
                    self.state = ParseState::StringSkip { esc: b == 0x1B };
                }
            }
        }
    }

    fn screen(&self) -> &Screen {
        if self.alt_active
            && let Some(alt) = self.alt.as_ref()
        {
            return alt;
        }
        &self.main
    }

    fn screen_mut(&mut self) -> &mut Screen {
        if self.alt_active
            && let Some(alt) = self.alt.as_mut()
        {
            return alt;
        }
        &mut self.main
    }

    fn execute_control(&mut self, b: u8) {
        match b {
            0x07 => {}
            0x08 => {
                let c = self.screen().col;
                let s = self.screen_mut();
                s.col = c.saturating_sub(1);
                s.pending = false;
            }
            0x09 => {
                let cols = self.cols;
                let c = self.screen().col;
                let next = ((c / 8) + 1) * 8;
                let s = self.screen_mut();
                s.col = next.min(cols - 1);
                s.pending = false;
            }
            0x0A..=0x0C => self.line_feed(),
            0x0D => {
                let s = self.screen_mut();
                s.col = 0;
                s.pending = false;
            }
            0x0E => self.use_g1 = true,
            0x0F => self.use_g1 = false,
            _ => {}
        }
    }

    fn print_char(&mut self, ch: char) {
        let special = if self.use_g1 { self.g1_special } else { self.g0_special };
        let ch = if special && (0x60..=0x7E).contains(&(ch as u32)) { dec_special(ch) } else { ch };
        self.print(ch);
    }

    fn print(&mut self, ch: char) {
        let width = char_width(ch);
        if width == 0 {
            return;
        }
        if width == 2 && self.cols < 2 {
            return;
        }
        if self.screen().pending {
            let s = self.screen_mut();
            s.col = 0;
            s.pending = false;
            self.line_feed();
        }
        if width == 2 && self.screen().col + 2 > self.cols {
            let s = self.screen_mut();
            s.col = 0;
            self.line_feed();
        }
        let cols = self.cols;
        if self.insert_mode {
            let row = self.screen().row;
            let col = self.screen().col;
            let line = &mut self.screen_mut().cells[row];
            for _ in 0..width {
                line.insert(col, Cell::default());
            }
            line.truncate(cols);
        }
        let (row, col, attr) = (self.screen().row, self.screen().col, self.attr);
        let end = col + width;
        let autowrap = self.autowrap;
        {
            let s = self.screen_mut();
            s.cells[row][col] = Cell { ch, fg: attr.fg, bg: attr.bg, flags: attr.flags, cont: false };
            if width == 2 && col + 1 < cols {
                s.cells[row][col + 1] = Cell { ch: ' ', fg: attr.fg, bg: attr.bg, flags: attr.flags, cont: true };
            }
            if end >= cols {
                s.col = cols - 1;
                s.pending = autowrap;
            } else {
                s.col = end;
            }
        }
        self.last_printed = Some(ch);
    }

    fn line_feed(&mut self) {
        self.screen_mut().pending = false;
        let (row, bottom) = {
            let s = self.screen();
            (s.row, s.bottom.min(self.rows - 1))
        };
        if row >= bottom {
            self.scroll_up(1);
        } else if row + 1 < self.rows {
            self.screen_mut().row += 1;
        }
    }

    fn reverse_index(&mut self) {
        self.screen_mut().pending = false;
        let (row, top) = {
            let s = self.screen();
            (s.row, s.top.min(self.rows - 1))
        };
        if row <= top {
            self.scroll_down(1);
        } else if row > 0 {
            self.screen_mut().row -= 1;
        }
    }

    fn scroll_up(&mut self, n: usize) {
        let rows = self.rows;
        let cols = self.cols;
        let (top, bottom) = {
            let s = self.screen();
            (s.top.min(rows - 1), s.bottom.min(rows - 1))
        };
        if top > bottom {
            return;
        }
        let n = n.clamp(1, bottom - top + 1);
        if !self.alt_active && top == 0 && bottom == rows - 1 {
            for _ in 0..n {
                let old = self.main.cells.remove(0);
                self.main.cells.push(blank_row(cols));
                self.history.push_back(old);
                while self.history.len() > MAX_HISTORY {
                    self.history.pop_front();
                }
                if self.view_offset > 0 {
                    self.view_offset = (self.view_offset + 1).min(self.history.len());
                    self.new_output = true;
                }
            }
        } else {
            let region = &mut self.screen_mut().cells[top..=bottom];
            let len = region.len();
            let count = n.min(len);
            region.rotate_left(count);
            for line in &mut region[len - count..] {
                *line = blank_row(cols);
            }
        }
    }

    fn scroll_down(&mut self, n: usize) {
        let rows = self.rows;
        let cols = self.cols;
        let (top, bottom) = {
            let s = self.screen();
            (s.top.min(rows - 1), s.bottom.min(rows - 1))
        };
        if top > bottom {
            return;
        }
        let n = n.clamp(1, bottom - top + 1);
        let region = &mut self.screen_mut().cells[top..=bottom];
        let len = region.len();
        let count = n.min(len);
        region.rotate_right(count);
        for line in &mut region[..count] {
            *line = blank_row(cols);
        }
    }

    fn save_cursor(&mut self) {
        let attr = self.attr;
        let s = self.screen_mut();
        s.saved = Some((s.row, s.col, attr));
    }

    fn restore_cursor(&mut self) {
        let rows = self.rows;
        let cols = self.cols;
        if let Some((r, c, attr)) = self.screen().saved {
            self.attr = attr;
            let s = self.screen_mut();
            s.row = r.min(rows - 1);
            s.col = c.min(cols - 1);
            s.pending = false;
        }
    }

    fn enter_alt(&mut self, clear: bool, save_cursor: bool) {
        if save_cursor {
            self.save_cursor();
        }
        if !self.alt_active {
            let rows = self.rows;
            let cols = self.cols;
            let mut alt = Screen::new(rows, cols);
            if !clear {
                alt.cells = self.main.cells.clone();
            }
            self.alt = Some(alt);
            self.alt_active = true;
            self.view_offset = 0;
            self.new_output = false;
        } else if clear {
            let cols = self.cols;
            if let Some(alt) = self.alt.as_mut() {
                alt.clear(cols);
            }
        }
    }

    fn leave_alt(&mut self, restore_cursor: bool) {
        if self.alt_active {
            self.alt_active = false;
            self.alt = None;
            if restore_cursor {
                self.restore_cursor();
            }
            self.view_offset = 0;
            self.new_output = false;
        }
    }

    fn reset_all(&mut self) {
        let rows = self.rows;
        let cols = self.cols;
        self.main = Screen::new(rows, cols);
        self.alt = None;
        self.alt_active = false;
        self.history.clear();
        self.view_offset = 0;
        self.new_output = false;
        self.attr = Attr::default();
        self.cursor_visible = true;
        self.autowrap = true;
        self.app_cursor_keys = false;
        self.insert_mode = false;
        self.g0_special = false;
        self.g1_special = false;
        self.use_g1 = false;
        self.last_printed = None;
        self.utf8.reset();
        self.state = ParseState::Ground;
        self.csi_buf.clear();
    }

    fn handle_csi(&mut self, raw: &str, final_b: u8) {
        let mut private = None;
        let mut body = raw;
        if let Some(first) = body.as_bytes().first().copied()
            && matches!(first, b'?' | b'>' | b'<' | b'=')
        {
            private = Some(first);
            body = &body[1..];
        }
        let normalized = body.replace(':', ";");
        let params: Vec<i32> = if normalized.is_empty() {
            Vec::new()
        } else {
            normalized.split(';').map(|s| if s.is_empty() { -1 } else { s.parse::<i32>().unwrap_or(-1) }).collect()
        };
        let p = |idx: usize| -> i32 { params.get(idx).copied().unwrap_or(-1) };
        let count = |idx: usize| -> usize {
            let v = p(idx);
            if v <= 0 { 1 } else { v as usize }
        };

        match final_b {
            b'A' => self.move_up(count(0)),
            b'B' => self.move_down(count(0)),
            b'C' => self.move_right(count(0)),
            b'D' => self.move_left(count(0)),
            b'E' => {
                self.move_down(count(0));
                self.screen_mut().col = 0;
            }
            b'F' => {
                self.move_up(count(0));
                self.screen_mut().col = 0;
            }
            b'G' | b'`' => self.set_col(count(0) - 1),
            b'd' => self.set_row(count(0) - 1),
            b'H' | b'f' => self.set_cursor(count(0) - 1, count(1) - 1),
            b'J' => self.erase_display(p(0)),
            b'K' => self.erase_line(p(0)),
            b'L' => self.insert_lines(count(0)),
            b'M' => self.delete_lines(count(0)),
            b'@' => self.insert_chars(count(0)),
            b'P' => self.delete_chars(count(0)),
            b'X' => self.erase_chars(count(0)),
            b'S' => self.scroll_region_up_plain(count(0)),
            b'T' => self.scroll_region_down_plain(count(0)),
            b'r' => self.set_scroll_region(p(0), p(1)),
            b's' => self.save_cursor(),
            b'u' => self.restore_cursor(),
            b'm' => self.handle_sgr(&params),
            b'h' => {
                let private = private == Some(b'?');
                for &m in &params {
                    self.set_mode(private, m, true);
                }
            }
            b'l' => {
                let private = private == Some(b'?');
                for &m in &params {
                    self.set_mode(private, m, false);
                }
            }
            b'n' => {
                if private.is_none() {
                    match p(0) {
                        5 => self.responses.extend_from_slice(b"\x1b[0n"),
                        6 => {
                            let s = self.screen();
                            let r = s.row + 1;
                            let c = s.col + 1;
                            self.responses.extend_from_slice(format!("\x1b[{r};{c}R").as_bytes());
                        }
                        _ => {}
                    }
                }
            }
            b'c' => {
                if private == Some(b'>') {
                    self.responses.extend_from_slice(b"\x1b[>0;276;0c");
                } else if private.is_none() {
                    self.responses.extend_from_slice(b"\x1b[?1;2c");
                }
            }
            b't' => {
                if p(0) == 18 {
                    self.responses.extend_from_slice(format!("\x1b[8;{};{}t", self.rows, self.cols).as_bytes());
                }
            }
            b'b' => {
                if let Some(ch) = self.last_printed {
                    let n = count(0).min(4096);
                    for _ in 0..n {
                        self.print(ch);
                    }
                }
            }
            _ => {}
        }
    }

    fn move_up(&mut self, n: usize) {
        let rows = self.rows;
        let (row, top) = {
            let s = self.screen();
            (s.row, s.top.min(rows - 1))
        };
        let new_row = if row >= top { row.saturating_sub(n).max(top) } else { row.saturating_sub(n) };
        let s = self.screen_mut();
        s.row = new_row.min(rows - 1);
        s.pending = false;
    }

    fn move_down(&mut self, n: usize) {
        let rows = self.rows;
        let (row, bottom) = {
            let s = self.screen();
            (s.row, s.bottom.min(rows - 1))
        };
        let new_row = if row <= bottom { (row + n).min(bottom) } else { (row + n).min(rows - 1) };
        let s = self.screen_mut();
        s.row = new_row;
        s.pending = false;
    }

    fn move_left(&mut self, n: usize) {
        let s = self.screen_mut();
        s.col = s.col.saturating_sub(n);
        s.pending = false;
    }

    fn move_right(&mut self, n: usize) {
        let cols = self.cols;
        let s = self.screen_mut();
        s.col = (s.col + n).min(cols - 1);
        s.pending = false;
    }

    fn set_col(&mut self, col: usize) {
        let cols = self.cols;
        let s = self.screen_mut();
        s.col = col.min(cols - 1);
        s.pending = false;
    }

    fn set_row(&mut self, row: usize) {
        let rows = self.rows;
        let s = self.screen_mut();
        s.row = row.min(rows - 1);
        s.pending = false;
    }

    fn set_cursor(&mut self, row: usize, col: usize) {
        let rows = self.rows;
        let cols = self.cols;
        let s = self.screen_mut();
        s.row = row.min(rows - 1);
        s.col = col.min(cols - 1);
        s.pending = false;
    }

    fn erase_in_row(&mut self, row: usize, start: usize, end_exclusive: usize) {
        let cols = self.cols;
        let s = self.screen_mut();
        if row >= s.cells.len() {
            return;
        }
        let start = start.min(cols);
        let end = end_exclusive.min(cols);
        for cell in &mut s.cells[row][start..end] {
            *cell = Cell::default();
        }
    }

    fn clear_row(&mut self, row: usize) {
        let cols = self.cols;
        let s = self.screen_mut();
        if row < s.cells.len() {
            s.cells[row] = blank_row(cols);
        }
    }

    fn erase_display(&mut self, mode: i32) {
        let mode = if mode < 0 { 0 } else { mode };
        let rows = self.rows;
        let cols = self.cols;
        let (r, c) = {
            let s = self.screen();
            (s.row.min(rows - 1), s.col.min(cols - 1))
        };
        match mode {
            0 => {
                self.erase_in_row(r, c, cols);
                for rr in r + 1..rows {
                    self.clear_row(rr);
                }
            }
            1 => {
                for rr in 0..r {
                    self.clear_row(rr);
                }
                self.erase_in_row(r, 0, c + 1);
            }
            2 | 3 => {
                for rr in 0..rows {
                    self.clear_row(rr);
                }
                if mode == 3 {
                    self.history.clear();
                    self.view_offset = 0;
                    self.new_output = false;
                }
            }
            _ => {}
        }
    }

    fn erase_line(&mut self, mode: i32) {
        let mode = if mode < 0 { 0 } else { mode };
        let rows = self.rows;
        let cols = self.cols;
        let (r, c) = {
            let s = self.screen();
            (s.row.min(rows - 1), s.col.min(cols - 1))
        };
        match mode {
            0 => self.erase_in_row(r, c, cols),
            1 => self.erase_in_row(r, 0, c + 1),
            2 => self.clear_row(r),
            _ => {}
        }
    }

    fn insert_lines(&mut self, n: usize) {
        let rows = self.rows;
        let cols = self.cols;
        let (r, top, bottom) = {
            let s = self.screen();
            (s.row, s.top.min(rows - 1), s.bottom.min(rows - 1))
        };
        if r < top || r > bottom {
            return;
        }
        let region = &mut self.screen_mut().cells[r..=bottom];
        let len = region.len();
        let count = n.clamp(1, len);
        region.rotate_right(count);
        for line in &mut region[..count] {
            *line = blank_row(cols);
        }
    }

    fn delete_lines(&mut self, n: usize) {
        let rows = self.rows;
        let cols = self.cols;
        let (r, top, bottom) = {
            let s = self.screen();
            (s.row, s.top.min(rows - 1), s.bottom.min(rows - 1))
        };
        if r < top || r > bottom {
            return;
        }
        let region = &mut self.screen_mut().cells[r..=bottom];
        let len = region.len();
        let count = n.clamp(1, len);
        region.rotate_left(count);
        for line in &mut region[len - count..] {
            *line = blank_row(cols);
        }
    }

    fn insert_chars(&mut self, n: usize) {
        let cols = self.cols;
        let (r, c) = {
            let s = self.screen();
            (s.row, s.col)
        };
        let line = &mut self.screen_mut().cells[r];
        let n = n.min(cols - c);
        for _ in 0..n {
            line.insert(c, Cell::default());
        }
        line.truncate(cols);
    }

    fn delete_chars(&mut self, n: usize) {
        let cols = self.cols;
        let (r, c) = {
            let s = self.screen();
            (s.row, s.col)
        };
        let line = &mut self.screen_mut().cells[r];
        let end = (c + n).min(cols);
        line.drain(c..end);
        line.resize(cols, Cell::default());
    }

    fn erase_chars(&mut self, n: usize) {
        let cols = self.cols;
        let (r, c) = {
            let s = self.screen();
            (s.row, s.col)
        };
        self.erase_in_row(r, c, (c + n).min(cols));
    }

    fn scroll_region_up_plain(&mut self, n: usize) {
        let rows = self.rows;
        let cols = self.cols;
        let (top, bottom) = {
            let s = self.screen();
            (s.top.min(rows - 1), s.bottom.min(rows - 1))
        };
        if top > bottom {
            return;
        }
        let region = &mut self.screen_mut().cells[top..=bottom];
        let len = region.len();
        let count = n.clamp(1, len);
        region.rotate_left(count);
        for line in &mut region[len - count..] {
            *line = blank_row(cols);
        }
    }

    fn scroll_region_down_plain(&mut self, n: usize) {
        let rows = self.rows;
        let cols = self.cols;
        let (top, bottom) = {
            let s = self.screen();
            (s.top.min(rows - 1), s.bottom.min(rows - 1))
        };
        if top > bottom {
            return;
        }
        let region = &mut self.screen_mut().cells[top..=bottom];
        let len = region.len();
        let count = n.clamp(1, len);
        region.rotate_right(count);
        for line in &mut region[..count] {
            *line = blank_row(cols);
        }
    }

    fn set_scroll_region(&mut self, top_param: i32, bottom_param: i32) {
        let rows = self.rows;
        let top = if top_param <= 0 { 0 } else { (top_param - 1) as usize };
        let bottom = if bottom_param <= 0 { rows - 1 } else { (bottom_param - 1) as usize };
        let top = top.min(rows - 1);
        let bottom = bottom.min(rows - 1);
        if top < bottom {
            let s = self.screen_mut();
            s.top = top;
            s.bottom = bottom;
            s.row = 0;
            s.col = 0;
            s.pending = false;
        }
    }

    fn set_mode(&mut self, private: bool, mode: i32, enable: bool) {
        if private {
            match mode {
                1 => self.app_cursor_keys = enable,
                7 => self.autowrap = enable,
                25 => self.cursor_visible = enable,
                47 => {
                    if enable {
                        self.enter_alt(false, false);
                    } else {
                        self.leave_alt(false);
                    }
                }
                1047 => {
                    if enable {
                        self.enter_alt(true, false);
                    } else {
                        self.leave_alt(false);
                    }
                }
                1048 => {
                    if enable {
                        self.save_cursor();
                    } else {
                        self.restore_cursor();
                    }
                }
                1049 => {
                    if enable {
                        self.enter_alt(true, true);
                    } else {
                        self.leave_alt(true);
                    }
                }
                _ => {}
            }
        } else if mode == 4 {
            self.insert_mode = enable;
        }
    }

    fn handle_sgr(&mut self, params: &[i32]) {
        let vals: Vec<i32> = if params.is_empty() { vec![0] } else { params.to_vec() };
        let mut i = 0;
        while i < vals.len() {
            let v = vals[i];
            match v {
                0 => self.attr = Attr::default(),
                1 => self.attr.flags |= BOLD,
                2 => self.attr.flags |= DIM,
                3 => self.attr.flags |= ITALIC,
                4 => self.attr.flags |= UNDERLINE,
                7 => self.attr.flags |= INVERSE,
                21 | 22 => self.attr.flags &= !(BOLD | DIM),
                23 => self.attr.flags &= !ITALIC,
                24 => self.attr.flags &= !UNDERLINE,
                27 => self.attr.flags &= !INVERSE,
                30..=37 => self.attr.fg = TermColor::Indexed((v - 30) as u8),
                39 => self.attr.fg = TermColor::Default,
                40..=47 => self.attr.bg = TermColor::Indexed((v - 40) as u8),
                49 => self.attr.bg = TermColor::Default,
                90..=97 => self.attr.fg = TermColor::Indexed((v - 90 + 8) as u8),
                100..=107 => self.attr.bg = TermColor::Indexed((v - 100 + 8) as u8),
                38 | 48 => {
                    let is_fg = v == 38;
                    if i + 1 < vals.len() {
                        let mode = vals[i + 1];
                        if mode == 5 {
                            if i + 2 < vals.len() {
                                let idx = vals[i + 2].clamp(0, 255) as u8;
                                if is_fg {
                                    self.attr.fg = TermColor::Indexed(idx);
                                } else {
                                    self.attr.bg = TermColor::Indexed(idx);
                                }
                                i += 2;
                            }
                        } else if mode == 2 {
                            let mut base = i + 2;
                            if base < vals.len() && vals[base] < 0 {
                                base += 1;
                            }
                            if base + 2 < vals.len() {
                                let r = vals[base].clamp(0, 255) as u8;
                                let g = vals[base + 1].clamp(0, 255) as u8;
                                let b = vals[base + 2].clamp(0, 255) as u8;
                                if is_fg {
                                    self.attr.fg = TermColor::Rgb(r, g, b);
                                } else {
                                    self.attr.bg = TermColor::Rgb(r, g, b);
                                }
                                i = base + 2;
                            }
                        }
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }

    /// 滚动历史视图：正数向上看旧输出，负数向底部。
    pub fn scroll_view(&mut self, delta: i32) {
        if self.alt_active {
            return;
        }
        let max = self.history.len();
        let cur = self.view_offset as i64 + delta as i64;
        let next = cur.clamp(0, max as i64) as usize;
        self.view_offset = next;
        if next == 0 {
            self.new_output = false;
        }
    }

    pub fn scroll_bottom(&mut self) {
        self.view_offset = 0;
        self.new_output = false;
    }

    pub fn resize(&mut self, rows: usize, cols: usize) {
        let rows = rows.max(2);
        let cols = cols.max(2);
        if rows == self.rows && cols == self.cols {
            return;
        }
        resize_screen(&mut self.main, rows, cols);
        if let Some(alt) = self.alt.as_mut() {
            resize_screen(alt, rows, cols);
        }
        for line in self.history.iter_mut() {
            resize_line(line, cols);
        }
        self.rows = rows;
        self.cols = cols;
        if self.alt_active {
            self.view_offset = 0;
            self.new_output = false;
        } else {
            self.view_offset = self.view_offset.min(self.history.len());
        }
    }

    pub fn snapshot(&self) -> TermSnapshot {
        let rows = self.rows;
        let cols = self.cols;
        let hist_len = if self.alt_active { 0 } else { self.history.len() };
        let offset = if self.alt_active { 0 } else { self.view_offset.min(hist_len) };
        let start = hist_len - offset;
        let mut runs = Vec::new();
        for row in 0..rows {
            let abs = start + row;
            let cells: &[Cell] = if self.alt_active {
                match self.alt.as_ref() {
                    Some(a) => a.cells[abs.min(rows - 1)].as_slice(),
                    None => &[],
                }
            } else if abs < hist_len {
                self.history[abs].as_slice()
            } else {
                let sr = abs - hist_len;
                self.main.cells[sr.min(rows - 1)].as_slice()
            };
            append_line_runs(cells, row as i32, cols, &mut runs);
        }
        let screen = self.screen();
        let cursor_abs = hist_len + screen.row;
        let cursor_row = cursor_abs as i32 - start as i32;
        let cursor_visible = self.cursor_visible && cursor_row >= 0 && cursor_row < rows as i32;
        TermSnapshot {
            runs,
            cursor_row,
            cursor_col: screen.col as i32,
            cursor_visible,
            scrolled: offset > 0 && !self.alt_active,
            new_output: self.new_output && offset > 0,
            scroll_info: if offset > 0 { format!("历史 +{offset} 行") } else { String::new() },
        }
    }
}

fn resize_line(line: &mut Vec<Cell>, cols: usize) {
    line.truncate(cols);
    if line.len() < cols {
        line.resize(cols, Cell::default());
    }
}

fn resize_screen(screen: &mut Screen, rows: usize, cols: usize) {
    for line in &mut screen.cells {
        resize_line(line, cols);
    }
    screen.cells.truncate(rows);
    while screen.cells.len() < rows {
        screen.cells.push(blank_row(cols));
    }
    screen.row = screen.row.min(rows - 1);
    screen.col = screen.col.min(cols - 1);
    screen.top = 0;
    screen.bottom = rows - 1;
    screen.pending = false;
    if let Some((r, c, _)) = screen.saved {
        screen.saved = Some((r.min(rows - 1), c.min(cols - 1), Attr::default()));
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Style {
    fg: Color,
    bg: Color,
    bold: bool,
    underline: bool,
}

fn resolve_rgb(color: TermColor, is_fg: bool, bold: bool) -> (u8, u8, u8) {
    match color {
        TermColor::Default => {
            if is_fg {
                FG_DEFAULT
            } else {
                BG_DEFAULT
            }
        }
        TermColor::Indexed(idx) => {
            if is_fg && bold && idx < 8 {
                PALETTE[(idx + 8) as usize]
            } else {
                indexed_rgb(idx)
            }
        }
        TermColor::Rgb(r, g, b) => (r, g, b),
    }
}

fn indexed_rgb(idx: u8) -> (u8, u8, u8) {
    if idx < 16 {
        PALETTE[idx as usize]
    } else if idx < 232 {
        let i = (idx - 16) as usize;
        let r = CUBE_LEVELS[i / 36];
        let g = CUBE_LEVELS[(i / 6) % 6];
        let b = CUBE_LEVELS[i % 6];
        (r, g, b)
    } else {
        let v = 8 + (idx - 232) * 10;
        (v, v, v)
    }
}

fn blend(fg: (u8, u8, u8), bg: (u8, u8, u8), alpha: f32) -> (u8, u8, u8) {
    let f = |a: u8, b: u8| -> u8 { (a as f32 * alpha + b as f32 * (1.0 - alpha)).round().clamp(0.0, 255.0) as u8 };
    (f(fg.0, bg.0), f(fg.1, bg.1), f(fg.2, bg.2))
}

fn style_of(cell: &Cell) -> Style {
    let bold = cell.flags & BOLD != 0;
    let underline = cell.flags & UNDERLINE != 0;
    let mut fg = resolve_rgb(cell.fg, true, bold);
    let mut bg = resolve_rgb(cell.bg, false, false);
    if cell.flags & DIM != 0 && !bold {
        fg = blend(fg, bg, 0.55);
    }
    if cell.flags & INVERSE != 0 {
        std::mem::swap(&mut fg, &mut bg);
    }
    Style {
        fg: Color::from_rgb_u8(fg.0, fg.1, fg.2),
        bg: Color::from_rgb_u8(bg.0, bg.1, bg.2),
        bold,
        underline,
    }
}

fn append_line_runs(cells: &[Cell], row: i32, cols: usize, out: &mut Vec<TermSpan>) {
    let len = cells.len().min(cols);
    let mut end = len;
    while end > 0 && cells[end - 1].is_blank_default() {
        end -= 1;
    }
    let mut col = 0;
    while col < end {
        let first = &cells[col];
        if first.cont {
            col += 1;
            continue;
        }
        let style = style_of(first);
        let start_col = col;
        let mut text = String::new();
        let mut width_cols = 0usize;
        while col < end {
            let c = &cells[col];
            if c.cont {
                col += 1;
                continue;
            }
            if style_of(c) != style {
                break;
            }
            let w = char_width(c.ch).max(1);
            text.push(c.ch);
            width_cols += w;
            col += 1;
        }
        if !text.is_empty() {
            out.push(TermSpan {
                row,
                col: start_col as i32,
                text: text.into(),
                fg: style.fg,
                bg: style.bg,
                bold: style.bold,
                underline: style.underline,
                width: width_cols as i32,
            });
        }
    }
}

fn char_width(ch: char) -> usize {
    let c = ch as u32;
    if c < 0x20 || (0x7F..0xA0).contains(&c) {
        return 0;
    }
    if (0x0300..=0x036F).contains(&c) || (0x200B..=0x200F).contains(&c) || (0xFE00..=0xFE0F).contains(&c) || c == 0x200D
    {
        return 0;
    }
    if is_wide(c) { 2 } else { 1 }
}

fn is_wide(c: u32) -> bool {
    matches!(
        c,
        0x1100..=0x115F
            | 0x2E80..=0x303E
            | 0x3041..=0x33FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xA000..=0xA4CF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE19
            | 0xFE30..=0xFE6F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1F300..=0x1FAFF
            | 0x20000..=0x3FFFD
    )
}

fn dec_special(ch: char) -> char {
    match ch {
        '`' => '◆',
        'a' => '▒',
        'b' => '␉',
        'c' => '␌',
        'd' => '␍',
        'e' => '␊',
        'f' => '°',
        'g' => '±',
        'h' => '␤',
        'i' => '␋',
        'j' => '┘',
        'k' => '┐',
        'l' => '┌',
        'm' => '└',
        'n' => '┼',
        'o' => '⎺',
        'p' => '⎻',
        'q' => '─',
        'r' => '⎼',
        's' => '⎽',
        't' => '├',
        'u' => '┤',
        'v' => '┴',
        'w' => '┬',
        'x' => '│',
        'y' => '≤',
        'z' => '≥',
        '{' => 'π',
        '|' => '≠',
        '}' => '£',
        '~' => '·',
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row_text(p: &TerminalParser, row: usize) -> String {
        let s = p.screen();
        s.cells[row].iter().filter(|c| !c.cont).map(|c| c.ch).collect::<String>().trim_end().to_string()
    }

    #[test]
    fn print_wrap_and_cursor() {
        let mut p = TerminalParser::new(3, 5);
        p.feed(b"abcdef");
        assert_eq!(row_text(&p, 0), "abcde");
        assert_eq!(row_text(&p, 1), "f");
        assert_eq!(p.screen().col, 1);
        assert_eq!(p.screen().row, 1);
        let snap = p.snapshot();
        assert_eq!(snap.cursor_row, 1);
        assert_eq!(snap.cursor_col, 1);
    }

    #[test]
    fn control_chars() {
        let mut p = TerminalParser::new(4, 20);
        p.feed(b"ab\x08c\r\nd\tX");
        assert_eq!(row_text(&p, 0), "ac");
        assert_eq!(row_text(&p, 1), "d       X");
    }

    #[test]
    fn sgr_colors_and_attrs() {
        let mut p = TerminalParser::new(2, 12);
        p.feed(b"\x1b[31;1;4mR\x1b[0mN");
        let snap = p.snapshot();
        assert_eq!(snap.runs.len(), 2);
        assert_eq!(snap.runs[0].text.as_str(), "R");
        assert!(snap.runs[0].bold);
        assert!(snap.runs[0].underline);
        // bold red → idx 1 + bright → #F14C4C
        assert_eq!(
            (snap.runs[0].fg.red(), snap.runs[0].fg.green(), snap.runs[0].fg.blue()),
            (0xF1, 0x4C, 0x4C)
        );
        assert_eq!(snap.runs[1].text.as_str(), "N");
        assert!(!snap.runs[1].bold);
    }

    #[test]
    fn sgr_256_and_truecolor() {
        let mut p = TerminalParser::new(2, 12);
        p.feed(b"\x1b[38;5;196mA\x1b[48;2;1;2;3mB");
        let snap = p.snapshot();
        assert_eq!(
            (snap.runs[0].fg.red(), snap.runs[0].fg.green(), snap.runs[0].fg.blue()),
            (255, 0, 0)
        );
        assert_eq!(
            (snap.runs[1].bg.red(), snap.runs[1].bg.green(), snap.runs[1].bg.blue()),
            (1, 2, 3)
        );
    }

    #[test]
    fn cursor_position_and_erase() {
        let mut p = TerminalParser::new(4, 10);
        p.feed(b"hello\r\nworld");
        p.feed(b"\x1b[1;1H\x1b[K");
        assert_eq!(row_text(&p, 0), "");
        assert_eq!(row_text(&p, 1), "world");
        p.feed(b"\x1b[2;2H\x1b[K");
        assert_eq!(row_text(&p, 1), "w");
        p.feed(b"\x1b[2J");
        assert_eq!(row_text(&p, 1), "");
    }

    #[test]
    fn edit_chars_and_lines() {
        let mut p = TerminalParser::new(3, 10);
        p.feed(b"abcdef");
        p.feed(b"\x1b[1;3H\x1b[2P");
        assert_eq!(row_text(&p, 0), "abef");
        p.feed(b"\x1b[1;2H\x1b[2@");
        assert_eq!(row_text(&p, 0), "a  bef");
    }

    #[test]
    fn scrollback_history() {
        let mut p = TerminalParser::new(2, 5);
        p.feed(b"a\r\nb\r\nc");
        assert_eq!(p.history.len(), 1);
        assert_eq!(row_text(&p, 0), "b");
        assert_eq!(row_text(&p, 1), "c");
        assert!(!p.snapshot().scrolled);
        p.scroll_view(1);
        let snap = p.snapshot();
        assert!(snap.scrolled);
        assert_eq!(snap.runs[0].text.as_str(), "a");
        p.feed(b"\r\nd");
        // 新输出不抢滚动位置，并标记 new_output
        assert!(p.snapshot().new_output);
        p.scroll_bottom();
        assert!(!p.snapshot().scrolled);
        assert!(!p.snapshot().new_output);
    }

    #[test]
    fn alt_screen_restores_main() {
        let mut p = TerminalParser::new(3, 10);
        p.feed(b"main");
        let before = p.screen().col;
        p.feed(b"\x1b[?1049h");
        assert!(p.alt_active);
        p.feed(b"\x1b[2J\x1b[Halt");
        assert_eq!(row_text(&p, 0), "alt");
        p.feed(b"\x1b[?1049l");
        assert!(!p.alt_active);
        assert_eq!(row_text(&p, 0), "main");
        assert_eq!(p.screen().col, before);
    }

    #[test]
    fn utf8_and_wide_chars() {
        let mut p = TerminalParser::new(2, 8);
        let bytes = "中a".as_bytes();
        for b in bytes {
            p.feed(&[*b]);
        }
        assert_eq!(p.screen().cells[0][0].ch, '中');
        assert!(p.screen().cells[0][1].cont);
        assert_eq!(p.screen().cells[0][2].ch, 'a');
        assert_eq!(p.screen().col, 3);
        let snap = p.snapshot();
        assert_eq!(snap.runs[0].text.as_str(), "中a");
        assert_eq!(snap.runs[0].width, 3);
    }

    #[test]
    fn osc_dcs_skipped_and_charset_line_drawing() {
        let mut p = TerminalParser::new(2, 12);
        p.feed(b"\x1b]0;title\x07\x1bPignored\x1b\\ok");
        assert_eq!(row_text(&p, 0), "ok");
        p.feed(b"\r\n\x1b(0lqk\x1b(B");
        assert_eq!(row_text(&p, 1), "┌─┐");
    }

    #[test]
    fn dsr_da_window_responses() {
        let mut p = TerminalParser::new(5, 10);
        p.feed(b"\x1b[6n");
        let r = p.feed(b"\x1b[3;4H\x1b[6n");
        assert_eq!(String::from_utf8_lossy(&r), "\x1b[3;4R");
        assert_eq!(String::from_utf8_lossy(&p.feed(b"\x1b[c")), "\x1b[?1;2c");
        assert_eq!(String::from_utf8_lossy(&p.feed(b"\x1b[18t")), "\x1b[8;5;10t");
    }

    #[test]
    fn scroll_region_limits_scroll() {
        let mut p = TerminalParser::new(4, 8);
        p.feed(b"1\r\n2\r\n3\r\n4");
        p.feed(b"\x1b[2;3r");
        p.feed(b"\x1b[3;1H\nX");
        assert_eq!(row_text(&p, 0), "1");
        assert_eq!(row_text(&p, 1), "3");
        assert_eq!(row_text(&p, 2), "X");
        assert_eq!(row_text(&p, 3), "4");
    }

    #[test]
    fn resize_preserves_content() {
        let mut p = TerminalParser::new(2, 12);
        p.feed(b"0123456789AB\r\nworld");
        p.resize(4, 10);
        assert_eq!(row_text(&p, 0), "0123456789");
        assert_eq!(row_text(&p, 1), "world");
        p.resize(3, 12);
        assert_eq!(row_text(&p, 0), "0123456789");
        assert_eq!(row_text(&p, 2), "");
    }

    #[test]
    fn dec_private_cursor_mode() {
        let mut p = TerminalParser::new(2, 10);
        assert!(!p.app_cursor_keys());
        p.feed(b"\x1b[?1h");
        assert!(p.app_cursor_keys());
        p.feed(b"\x1b[?1l");
        assert!(!p.app_cursor_keys());
        p.feed(b"\x1b[?25l");
        assert!(!p.snapshot().cursor_visible);
    }
}

//! 文件管理 App 控制器（panel 内唯一业务层）。
//!
//! 结构：
//! - 浏览：目录加载/排序过滤/选择/剪贴板/长按计时/位置与路径/排序面板
//! - 输入页：新建/重命名/前往路径/压缩命名/查找（原生 TextInput + 公共 input 键盘）
//! - 搜索页：当前目录即时过滤 + 面板侧递归搜索（限深度/条数、可取消）
//! - 预览/编辑器（`files-preview` 视图）：文本着色窗口、查找、图片缩放/切换、十六进制、
//!   信息卡、原生多行 TextInput 编辑（保存冲突保护）
//! - 后台任务：目录加载、缩略图队列、递归复制/移动、粘贴/重命名/删除/压缩/解压/目录大小
//!
//! 仅通过 [`api::FsBackend`] 访问文件；demo 模式由 `demo` 内存树替换。

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use slint::platform::{Key, WindowEvent};
use slint::{Color, ComponentHandle, Image, Model, ModelRc, SharedString, VecModel, Weak};

use super::{AppMeta, PanelApp};
use crate::runtime::{pause_background_ui, resume_background_ui, spawn_named, tracing_or_log};
use crate::{
    App, FileAction, FileCrumb, FileHexRow, FilePlace, FilePreview, FilePropRow, FileRow, FileRun, FilesApp, Theme,
};

mod api;
mod demo;
mod highlight;
mod ops;

use api::{Entry, FsBackend};
use highlight as hl;
use highlight::{Lang, Style};

const TEXT_CHUNK: usize = 256 * 1024;
const EDIT_LIMIT: usize = 1024 * 1024;
const HEX_PAGE_SIZE: u64 = 512;
const PREVIEW_VISIBLE_ROWS: usize = 56;
const IMAGE_VIEW_W: f32 = 524.0;
const IMAGE_VIEW_H: f32 = 940.0;
const THUMB_LIMIT: usize = 96;
static THUMB_GEN: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static THUMB_IMAGES: RefCell<HashMap<String, Image>> = RefCell::new(HashMap::new());
}

static DEMO: AtomicBool = AtomicBool::new(false);
static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| Mutex::new(State::new()));
static CANCEL: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);

pub(crate) fn demo_mode() -> bool {
    DEMO.load(Ordering::Relaxed)
}

fn backend() -> &'static dyn FsBackend {
    api::backend()
}

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

// ────────────────────────── 状态定义 ──────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ClipMode {
    Copy,
    Cut,
}

#[derive(Clone)]
struct Clipboard {
    mode: ClipMode,
    entries: Vec<Entry>,
}

#[derive(Clone)]
enum InputMode {
    Mkdir,
    NewFile,
    NewText,
    Rename { from: String, parent: String },
    Goto,
    Compress { entries: Vec<Entry>, format: String, default_name: String },
    Find,
}

struct InputState {
    mode: InputMode,
    value: String,
}

struct SearchState {
    query: String,
    recursive: bool,
    results: Vec<Entry>,
}

#[derive(Clone)]
struct PreviewState {
    path: String,
    name: String,
    entry: Entry,
    kind: String,
    lang: Lang,
    // 文本
    text: String,
    total_size: usize,
    loaded_size: usize,
    eof: bool,
    read_only_note: Option<String>,
    can_edit: bool,
    lines: Vec<Vec<(char, Style)>>,
    visual: Vec<hl::VisualRow>,
    cols: usize,
    top: usize,
    highlight: bool,
    markdown_view: bool,
    find_query: String,
    matches: Vec<(usize, usize, usize)>,
    find_cur: usize,
    // 图片
    image_list: Vec<String>,
    image_index: usize,
    zoom: f32,
    orig_dims: Option<(u32, u32)>,
    thumb_dims: (u32, u32),
    // 十六进制
    hex_page: usize,
    hex_pages: usize,
}

struct EditState {
    path: String,
    opened_size: u64,
    saved_text: String,
    current: String,
    dirty: bool,
    saved_any: bool,
}

struct ExtractState {
    archive: Entry,
    base_dir: String,
    new_dir: bool,
    overwrite: bool,
}

#[derive(Clone)]
enum ActionCtx {
    Entry { entry: Entry, from_preview: bool },
    Selection { entries: Vec<Entry> },
    ConflictPaste { entries: Vec<(Entry, String)>, mode: ClipMode, target_dir: String },
}

struct State {
    cwd: String,
    entries: Vec<Entry>,
    view: Vec<Entry>,
    thumbs: HashMap<String, Vec<u8>>,
    thumb_order: VecDeque<String>,
    selection: HashSet<String>,
    selection_mode: bool,
    sort_key: String,
    sort_desc: bool,
    show_hidden: bool,
    clipboard: Option<Clipboard>,
    input: Option<InputState>,
    search: Option<SearchState>,
    preview: Option<PreviewState>,
    edit: Option<EditState>,
    extract: Option<ExtractState>,
    action_ctx: Option<ActionCtx>,
    sheet: String,
    confirm_id: String,
    pending_delete: Vec<Entry>,
    pending_rename: Option<(String, String)>,
    pending_compress: Option<(Vec<Entry>, String, String)>,
    toast_gen: u64,
    load_gen: u64,
    preview_gen: u64,
    hex_gen: u64,
    search_gen: u64,
    press: Option<(String, u64)>,
    press_seq: u64,
    suppress_click: Option<String>,
    auto_edit: bool,
    headless_loaded: bool,
}

impl State {
    fn new() -> Self {
        Self {
            cwd: "/".into(),
            entries: Vec::new(),
            view: Vec::new(),
            thumbs: HashMap::new(),
            thumb_order: VecDeque::new(),
            selection: HashSet::new(),
            selection_mode: false,
            sort_key: "name".into(),
            sort_desc: false,
            show_hidden: false,
            clipboard: None,
            input: None,
            search: None,
            preview: None,
            edit: None,
            extract: None,
            action_ctx: None,
            sheet: String::new(),
            confirm_id: String::new(),
            pending_delete: Vec::new(),
            pending_rename: None,
            pending_compress: None,
            toast_gen: 0,
            load_gen: 0,
            preview_gen: 0,
            hex_gen: 0,
            search_gen: 0,
            press: None,
            press_seq: 0,
            suppress_click: None,
            auto_edit: false,
            headless_loaded: false,
        }
    }
}

impl PreviewState {
    fn blank(path: &str, name: &str, entry: Entry) -> Self {
        Self {
            path: path.to_string(),
            name: name.to_string(),
            entry,
            kind: "info".into(),
            lang: Lang::Plain,
            text: String::new(),
            total_size: 0,
            loaded_size: 0,
            eof: true,
            read_only_note: None,
            can_edit: false,
            lines: Vec::new(),
            visual: Vec::new(),
            cols: 62,
            top: 0,
            highlight: true,
            markdown_view: false,
            find_query: String::new(),
            matches: Vec::new(),
            find_cur: 0,
            image_list: Vec::new(),
            image_index: 0,
            zoom: 1.0,
            orig_dims: None,
            thumb_dims: (1, 1),
            hex_page: 0,
            hex_pages: 1,
        }
    }
}

// ────────────────────────── 小工具 ──────────────────────────

fn kind_label(kind: &str) -> &'static str {
    match kind {
        ops::KIND_FOLDER => "文件夹",
        ops::KIND_TEXT => "文本 / 代码",
        ops::KIND_IMAGE => "图片",
        ops::KIND_ARCHIVE => "压缩 / 归档",
        ops::KIND_AUDIO => "音频",
        ops::KIND_VIDEO => "视频",
        ops::KIND_PDF => "PDF 文档",
        _ => "二进制 / 其他",
    }
}

fn compute_meta(e: &Entry) -> String {
    let time = ops::format_time(e.modified);
    if e.is_dir {
        let mut s = String::from("文件夹");
        if e.is_symlink {
            s.push_str(" · 链接");
        }
        s.push_str(" · ");
        s.push_str(&time);
        s
    } else {
        format!("{} · {}", ops::format_size(e.size), time)
    }
}

fn build_row(e: &Entry, st: &State, meta_override: Option<&str>) -> FileRow {
    let kind = ops::classify(&e.name, e.is_dir);
    let has_thumb = !e.is_dir && kind == ops::KIND_IMAGE && st.thumbs.contains_key(&e.path);
    let img = if has_thumb {
        THUMB_IMAGES.with(|c| c.borrow().get(&e.path).cloned()).unwrap_or_default()
    } else {
        Image::default()
    };
    FileRow {
        name: e.name.clone().into(),
        path: e.path.clone().into(),
        is_dir: e.is_dir,
        is_symlink: e.is_symlink,
        kind: kind.into(),
        ext: ops::ext_tag(&e.name, e.is_dir).into(),
        meta: meta_override.map(str::to_string).unwrap_or_else(|| compute_meta(e)).into(),
        selected: st.selection.contains(&e.path),
        has_thumb,
        thumb: img,
    }
}

fn apply_view(ui: &App, st: &mut State) {
    st.view = ops::order_entries(st.entries.clone(), &st.sort_key, st.sort_desc, st.show_hidden);
    let rows: Vec<FileRow> = st.view.iter().map(|e| build_row(e, st, None)).collect();
    let g = ui.global::<FilesApp>();
    g.set_entries(ModelRc::new(VecModel::from(rows)));
    refresh_header(ui, st);
}

fn refresh_header(ui: &App, st: &State) {
    let g = ui.global::<FilesApp>();
    g.set_selection_mode(st.selection_mode);
    g.set_cwd(st.cwd.clone().into());
    g.set_cwd_name(ops::base_name(&st.cwd).into());
    let dirs = ops::count_dirs(&st.view);
    let files = st.view.len().saturating_sub(dirs);
    let hidden_total = st.entries.iter().filter(|e| e.name.starts_with('.')).count();
    let extra =
        if !st.show_hidden && hidden_total > 0 { format!(" · {hidden_total} 个隐藏") } else { String::new() };
    g.set_summary(format!("FILES · {} 项 · {dirs} 个文件夹 · {files} 个文件{extra}", st.view.len()).into());
    let sel: Vec<&Entry> = st.view.iter().filter(|e| st.selection.contains(&e.path)).collect();
    g.set_sel_count(sel.len() as i32);
    g.set_sel_has_dir(sel.iter().any(|e| e.is_dir));
    g.set_sel_all(!st.view.is_empty() && sel.len() == st.view.len());
}

fn refresh_selected_rows(ui: &App, st: &State) {
    let g = ui.global::<FilesApp>();
    let model = g.get_entries();
    if let Some(vm) = model.as_any().downcast_ref::<VecModel<FileRow>>() {
        for (i, e) in st.view.iter().enumerate() {
            if i >= vm.row_count() {
                break;
            }
            let sel = st.selection.contains(&e.path);
            if let Some(mut row) = vm.row_data(i)
                && row.selected != sel
            {
                row.selected = sel;
                vm.set_row_data(i, row);
            }
        }
    }
}

fn update_selection_ui(ui: &App, st: &State) {
    let g = ui.global::<FilesApp>();
    g.set_selection_mode(st.selection_mode);
    refresh_header(ui, st);
    refresh_selected_rows(ui, st);
}

fn refresh_clipboard_ui(ui: &App, st: &State) {
    let g = ui.global::<FilesApp>();
    match &st.clipboard {
        Some(c) if !c.entries.is_empty() => {
            g.set_clip_active(true);
            g.set_clip_mode(if c.mode == ClipMode::Copy { "copy" } else { "cut" }.into());
            g.set_clip_label(
                format!(
                    "已{} {} 项 · 前往目标目录后粘贴",
                    if c.mode == ClipMode::Copy { "复制" } else { "剪切" },
                    c.entries.len()
                )
                .into(),
            );
        }
        _ => {
            g.set_clip_active(false);
            g.set_clip_mode("".into());
            g.set_clip_label("".into());
        }
    }
}

fn set_sheet(ui: &App, sheet: &str) {
    ui.global::<FilesApp>().set_sheet(sheet.into());
}

fn close_all_overlays(ui: &App, st: &mut State) {
    ui.global::<FilePreview>().set_visible(false);
    ui.global::<FilePreview>().set_edit_visible(false);
    ui.global::<FilePreview>().set_loading(false);
    ui.global::<FilePreview>().set_error("".into());
    ui.global::<FilesApp>().set_input_visible(false);
    ui.global::<FilesApp>().set_search_visible(false);
    ui.global::<FilesApp>().set_sheet("".into());
    st.sheet.clear();
    st.input = None;
    st.search = None;
    st.preview = None;
    st.edit = None;
    st.action_ctx = None;
    st.extract = None;
    crate::keyboard::cancel(ui);
}

// ────────────────────────── 初始化 / 回调绑定 ──────────────────────────

fn install(app: &App, weak: Weak<App>, demo: bool) {
    DEMO.store(demo, Ordering::Relaxed);
    api::init_recent();

    {
        let w = weak.clone();
        app.global::<FilesApp>().on_open(move || open(&w));
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_close(move || close(&w));
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_refresh(move || {
            if let Some(ui) = w.upgrade() {
                let cwd = state().cwd.clone();
                start_load(&w, &ui, cwd, None, false);
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_back(move || back(&w));
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_entry_clicked(move |path: SharedString| {
            let Some(ui) = w.upgrade() else { return };
            let path = path.to_string();
            let mut st = state();
            if st.suppress_click.as_deref() == Some(path.as_str()) {
                st.suppress_click = None;
                return;
            }
            if st.selection_mode {
                if st.selection.contains(&path) {
                    st.selection.remove(&path);
                } else {
                    st.selection.insert(path);
                }
                update_selection_ui(&ui, &st);
                return;
            }
            let entry = st.view.iter().find(|e| e.path == path).cloned();
            let Some(entry) = entry else { return };
            drop(st);
            if entry.is_dir {
                start_load(&w, &ui, entry.path.clone(), None, true);
            } else {
                open_preview(&w, &ui, &entry.path);
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_entry_menu(move |path: SharedString| {
            let Some(ui) = w.upgrade() else { return };
            let path = path.to_string();
            let entry = state().view.iter().find(|e| e.path == path).cloned();
            if let Some(entry) = entry {
                open_entry_actions(&ui, &entry, false);
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_row_pressed(move |path: SharedString| {
            let path = path.to_string();
            let mut st = state();
            if st.selection_mode {
                return;
            }
            st.press_seq += 1;
            let seq = st.press_seq;
            st.press = Some((path.clone(), seq));
            st.suppress_click = None;
            drop(st);
            let w2 = w.clone();
            slint::Timer::single_shot(Duration::from_millis(420), move || {
                let Some(ui) = w2.upgrade() else { return };
                let mut st = state();
                if st.press.as_ref().map(|(p, s)| p == &path && *s == seq).unwrap_or(false) && !st.selection_mode {
                    st.press = None;
                    st.suppress_click = Some(path.clone());
                    st.selection_mode = true;
                    st.selection.clear();
                    st.selection.insert(path.clone());
                    crate::haptic::tap();
                    update_selection_ui(&ui, &st);
                }
            });
        });
    }
    {
        app.global::<FilesApp>().on_row_released(move || {
            let mut st = state();
            st.press = None;
        });
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_enter_selection(move || {
            if let Some(ui) = w.upgrade() {
                let mut st = state();
                if st.view.is_empty() {
                    return;
                }
                st.selection_mode = true;
                st.selection.clear();
                update_selection_ui(&ui, &st);
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_exit_selection(move || {
            if let Some(ui) = w.upgrade() {
                let mut st = state();
                st.selection_mode = false;
                st.selection.clear();
                update_selection_ui(&ui, &st);
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_select_all(move || {
            if let Some(ui) = w.upgrade() {
                let mut st = state();
                let all: Vec<String> = st.view.iter().map(|e| e.path.clone()).collect();
                if all.iter().all(|p| st.selection.contains(p)) {
                    st.selection.clear();
                } else {
                    st.selection = all.into_iter().collect();
                }
                update_selection_ui(&ui, &st);
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_selection_copy(move || {
            if let Some(ui) = w.upgrade() {
                let mut st = state();
                let entries: Vec<Entry> = st.view.iter().filter(|e| st.selection.contains(&e.path)).cloned().collect();
                if entries.is_empty() {
                    return;
                }
                st.clipboard = Some(Clipboard { mode: ClipMode::Copy, entries: entries.clone() });
                st.selection_mode = false;
                st.selection.clear();
                update_selection_ui(&ui, &st);
                refresh_clipboard_ui(&ui, &st);
                drop(st);
                set_toast(&ui, format!("已复制 {} 项，前往目标目录后粘贴", entries.len()), false);
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_selection_cut(move || {
            if let Some(ui) = w.upgrade() {
                let mut st = state();
                let entries: Vec<Entry> = st.view.iter().filter(|e| st.selection.contains(&e.path)).cloned().collect();
                if entries.is_empty() {
                    return;
                }
                st.clipboard = Some(Clipboard { mode: ClipMode::Cut, entries: entries.clone() });
                st.selection_mode = false;
                st.selection.clear();
                update_selection_ui(&ui, &st);
                refresh_clipboard_ui(&ui, &st);
                drop(st);
                set_toast(&ui, format!("已选择移动 {} 项，前往目标目录后粘贴", entries.len()), false);
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_selection_delete(move || {
            if let Some(ui) = w.upgrade() {
                let entries: Vec<Entry> = {
                    let st = state();
                    st.view.iter().filter(|e| st.selection.contains(&e.path)).cloned().collect()
                };
                if !entries.is_empty() {
                    open_delete_confirm(&ui, entries);
                }
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_selection_more(move || {
            if let Some(ui) = w.upgrade() {
                let entries: Vec<Entry> = {
                    let st = state();
                    st.view.iter().filter(|e| st.selection.contains(&e.path)).cloned().collect()
                };
                if entries.is_empty() {
                    return;
                }
                let mut actions = vec![
                    action("compress-zip", "压缩为 ZIP", "在当前目录生成 .zip 压缩包", "default", true),
                    action("compress-7z", "压缩为 7Z", "在当前目录生成 .7z 压缩包", "default", true),
                ];
                if entries.len() == 1 && entries[0].is_dir {
                    actions.push(action("dirsize", "统计文件夹大小", "递归统计文件数与占用", "default", true));
                }
                if entries.len() == 1 {
                    actions.push(action("props", "属性", "查看大小、权限、修改时间等", "default", true));
                }
                actions.push(action("deselect", "取消选择", "退出多选模式", "default", true));
                let mut st = state();
                let name = format!("已选 {} 项", st.selection.len());
                st.action_ctx = Some(ActionCtx::Selection { entries });
                let g = ui.global::<FilesApp>();
                g.set_sheet_entry_name(name.into());
                g.set_sheet_entry_meta("批量操作".into());
                g.set_sheet_actions(ModelRc::new(VecModel::from(actions)));
                g.set_sheet("actions".into());
                st.sheet = "actions".into();
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_paste_clipboard(move || {
            if let Some(ui) = w.upgrade() {
                paste_clipboard(&w, &ui);
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_clear_clipboard(move || {
            if let Some(ui) = w.upgrade() {
                let mut st = state();
                st.clipboard = None;
                refresh_clipboard_ui(&ui, &st);
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_open_sheet(move |name: SharedString| {
            let Some(ui) = w.upgrade() else { return };
            open_named_sheet(&w, &ui, name.as_str());
        });
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_close_sheet(move || {
            if let Some(ui) = w.upgrade() {
                let mut st = state();
                st.sheet.clear();
                st.confirm_id.clear();
                st.extract = None;
                set_sheet(&ui, "");
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_pick_sort(move |key: SharedString| {
            let Some(ui) = w.upgrade() else { return };
            let key = key.to_string();
            let mut st = state();
            st.sort_key = key.clone();
            let _ = device_monitor_settings::global().set("files.sort_key", &key);
            apply_view(&ui, &mut st);
            refresh_header(&ui, &st);
        });
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_toggle_sort_order(move || {
            let Some(ui) = w.upgrade() else { return };
            let mut st = state();
            st.sort_desc = !st.sort_desc;
            let _ = device_monitor_settings::global().set("files.sort_desc", if st.sort_desc { "1" } else { "0" });
            apply_view(&ui, &mut st);
        });
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_toggle_hidden(move || {
            let Some(ui) = w.upgrade() else { return };
            let mut st = state();
            st.show_hidden = !st.show_hidden;
            let hidden = !st.show_hidden;
            if hidden {
                let keep: HashSet<String> =
                    st.entries.iter().filter(|e| !e.name.starts_with('.')).map(|e| e.path.clone()).collect();
                st.selection.retain(|p| keep.contains(p));
            }
            let _ = device_monitor_settings::global().set("files.show_hidden", if st.show_hidden { "1" } else { "0" });
            apply_view(&ui, &mut st);
            refresh_selected_rows(&ui, &st);
        });
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_open_place(move |path: SharedString| {
            let Some(ui) = w.upgrade() else { return };
            let path = path.to_string();
            if path == "@goto" {
                open_input(&ui, InputMode::Goto);
                return;
            }
            let mut st = state();
            st.sheet.clear();
            st.extract = None;
            set_sheet(&ui, "");
            drop(st);
            start_load(&w, &ui, path, None, true);
        });
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_run_action(move |id: SharedString| {
            let Some(ui) = w.upgrade() else { return };
            run_action(&w, &ui, id.as_str());
        });
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_confirm_cancel(move || {
            let Some(ui) = w.upgrade() else { return };
            let id = {
                let mut st = state();
                let id = st.confirm_id.clone();
                if id == "edit-conflict" {
                    // 取消覆盖 → 重新加载磁盘版本
                    st.confirm_id.clear();
                    st.sheet.clear();
                    set_sheet(&ui, "");
                    drop(st);
                    reload_editor_from_disk(&w, &ui);
                    return;
                }
                st.confirm_id.clear();
                st.sheet.clear();
                set_sheet(&ui, "");
                id
            };
            let _ = id;
        });
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_confirm_ok(move || {
            let Some(ui) = w.upgrade() else { return };
            let id = { state().confirm_id.clone() };
            confirm_ok(&w, &ui, &id);
        });
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_dismiss_toast(move || {
            if let Some(ui) = w.upgrade() {
                ui.global::<FilesApp>().set_toast("".into());
                state().toast_gen += 1;
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_cancel_busy(move || {
            if let Some(flag) = CANCEL.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                flag.store(true, Ordering::Relaxed);
            }
            if let Some(ui) = w.upgrade() {
                ui.global::<FilesApp>().set_busy_text("正在取消…".into());
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_input_changed(move |text: SharedString| {
            let Some(ui) = w.upgrade() else { return };
            input_changed(&ui, text.as_str());
        });
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_input_cancel(move || {
            if let Some(ui) = w.upgrade() {
                close_input(&ui);
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_input_confirm(move || {
            if let Some(ui) = w.upgrade() {
                input_confirm(&w, &ui);
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_open_search(move || {
            if let Some(ui) = w.upgrade() {
                open_search(&ui);
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_search_changed(move |text: SharedString| {
            let Some(ui) = w.upgrade() else { return };
            search_changed(&w, &ui, text.as_str());
        });
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_search_close(move || {
            if let Some(ui) = w.upgrade() {
                close_search(&ui);
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_search_result_clicked(move |path: SharedString| {
            let Some(ui) = w.upgrade() else { return };
            let path = path.to_string();
            let entry = state().search.as_ref().and_then(|s| s.results.iter().find(|e| e.path == path).cloned());
            let Some(entry) = entry else { return };
            close_search(&ui);
            if entry.is_dir {
                start_load(&w, &ui, entry.path.clone(), None, true);
            } else {
                open_preview(&w, &ui, &entry.path);
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_search_result_menu(move |path: SharedString| {
            let Some(ui) = w.upgrade() else { return };
            let path = path.to_string();
            let entry = state().search.as_ref().and_then(|s| s.results.iter().find(|e| e.path == path).cloned());
            if let Some(entry) = entry {
                open_entry_actions(&ui, &entry, false);
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_toggle_search_scope(move || {
            let Some(ui) = w.upgrade() else { return };
            let query = {
                let mut st = state();
                let Some(s) = st.search.as_mut() else { return };
                s.recursive = !s.recursive;
                let r = s.recursive;
                let q = s.query.clone();
                ui.global::<FilesApp>().set_search_recursive(r);
                q
            };
            search_changed(&w, &ui, &query);
        });
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_search_submit(move || {
            let _ = &w;
        });
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_toggle_extract_newdir(move || {
            if let Some(ui) = w.upgrade() {
                let mut st = state();
                if let Some(ex) = st.extract.as_mut() {
                    ex.new_dir = !ex.new_dir;
                    sync_extract_ui(&ui, ex);
                }
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<FilesApp>().on_toggle_extract_overwrite(move || {
            if let Some(ui) = w.upgrade() {
                let mut st = state();
                if let Some(ex) = st.extract.as_mut() {
                    ex.overwrite = !ex.overwrite;
                    sync_extract_ui(&ui, ex);
                }
            }
        });
    }

    // ── 预览 / 编辑器回调 ──
    {
        let w = weak.clone();
        app.global::<FilePreview>().on_close(move || {
            if let Some(ui) = w.upgrade() {
                close_preview(&ui);
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<FilePreview>().on_action(move |id: SharedString| {
            let Some(ui) = w.upgrade() else { return };
            preview_action(&w, &ui, id.as_str());
        });
    }
    {
        let w = weak.clone();
        app.global::<FilePreview>().on_scroll(move |delta: i32| {
            let Some(ui) = w.upgrade() else { return };
            let mut st = state();
            let Some(p) = st.preview.as_mut() else { return };
            if p.kind != "text" {
                return;
            }
            let max = p.visual.len().saturating_sub(1);
            let new_top = (p.top as i32 + delta).clamp(0, max as i32) as usize;
            if new_top != p.top {
                p.top = new_top;
                render_text_window(&ui, p);
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<FilePreview>().on_scroll_top(move || {
            if let Some(ui) = w.upgrade() {
                let mut st = state();
                if let Some(p) = st.preview.as_mut() {
                    p.top = 0;
                    render_text_window(&ui, p);
                }
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<FilePreview>().on_viewport_cols(move |cols: i32| {
            let Some(ui) = w.upgrade() else { return };
            let mut st = state();
            let Some(p) = st.preview.as_mut() else { return };
            if p.kind != "text" {
                p.cols = cols as usize;
                return;
            }
            let cols = (cols as usize).clamp(24, 200);
            if cols != p.cols {
                p.cols = cols;
                rewrap_text(&ui, p, false);
            }
        });
    }
    {
        // 保留：Slint 若上报可见行数
        let w = weak.clone();
        app.global::<FilePreview>().on_viewport_rows(move |_rows: i32| {
            let _ = &w;
        });
    }
    {
        let w = weak.clone();
        app.global::<FilePreview>().on_find_next(move || {
            if let Some(ui) = w.upgrade() {
                find_step(&ui, 1);
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<FilePreview>().on_find_prev(move || {
            if let Some(ui) = w.upgrade() {
                find_step(&ui, -1);
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<FilePreview>().on_find_close(move || {
            if let Some(ui) = w.upgrade() {
                let mut st = state();
                if let Some(p) = st.preview.as_mut() {
                    p.find_query.clear();
                    p.matches.clear();
                    p.find_cur = 0;
                    render_text_window(&ui, p);
                    ui.global::<FilePreview>().set_find_active(false);
                    ui.global::<FilePreview>().set_find_query("".into());
                    ui.global::<FilePreview>().set_find_info("".into());
                }
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<FilePreview>().on_hex_first(move || hex_go(&w, 0));
    }
    {
        let w = weak.clone();
        app.global::<FilePreview>().on_hex_prev(move || {
            let cur = state().preview.as_ref().map(|p| p.hex_page).unwrap_or(0);
            hex_go(&w, cur.saturating_sub(1));
        });
    }
    {
        let w = weak.clone();
        app.global::<FilePreview>().on_hex_next(move || {
            let cur = state().preview.as_ref().map(|p| p.hex_page).unwrap_or(0);
            hex_go(&w, cur + 1);
        });
    }
    {
        let w = weak.clone();
        app.global::<FilePreview>().on_hex_last(move || {
            let last = state().preview.as_ref().map(|p| p.hex_pages.saturating_sub(1)).unwrap_or(0);
            hex_go(&w, last);
        });
    }
    {
        let w = weak.clone();
        app.global::<FilePreview>().on_image_prev(move || {
            if let Some(ui) = w.upgrade() {
                image_step(&w, &ui, -1);
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<FilePreview>().on_image_next(move || {
            if let Some(ui) = w.upgrade() {
                image_step(&w, &ui, 1);
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<FilePreview>().on_zoom_in(move || {
            if let Some(ui) = w.upgrade() {
                zoom_step(&ui, 1);
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<FilePreview>().on_zoom_out(move || {
            if let Some(ui) = w.upgrade() {
                zoom_step(&ui, -1);
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<FilePreview>().on_zoom_fit(move || {
            if let Some(ui) = w.upgrade() {
                let mut st = state();
                let Some(p) = st.preview.as_mut() else { return };
                p.zoom = if p.zoom > 1.01 { 1.0 } else { 2.0 };
                apply_image_zoom(&ui, p);
            }
        });
    }
    {
        let w = weak.clone();
        app.global::<FilePreview>().on_edit_changed(move |text: SharedString| {
            let Some(ui) = w.upgrade() else { return };
            let text = text.to_string();
            let mut st = state();
            let Some(edit) = st.edit.as_mut() else { return };
            edit.current = text.clone();
            edit.dirty = edit.current != edit.saved_text;
            let dirty = edit.dirty;
            let path = edit.path.clone();
            let chars = text.chars().count();
            let lines = text.matches('\n').count() + 1;
            let saved = edit.saved_text.clone();
            let changed = text != saved;
            drop(st);
            let g = ui.global::<FilePreview>();
            g.set_edit_dirty(dirty);
            g.set_edit_error("".into());
            g.set_edit_note(
                format!(
                    "{} 字符 · {} 行 · UTF-8{}",
                    chars,
                    lines,
                    if changed { " · 已修改" } else { " · 未修改" }
                )
                .into(),
            );
            let _ = path;
        });
    }
    let _ = app;
}

// ────────────────────────── 打开 / 关闭 ──────────────────────────

fn open(w: &Weak<App>) {
    let Some(ui) = w.upgrade() else { return };
    let g = ui.global::<FilesApp>();
    if g.get_visible() {
        return;
    }
    api::init_recent();
    {
        let mut st = state();
        *st = State::new();
        st.headless_loaded = true;
        let s = device_monitor_settings::global();
        st.sort_key = s.get("files.sort_key").unwrap_or_else(|| "name".into());
        if !matches!(st.sort_key.as_str(), "name" | "size" | "time" | "type") {
            st.sort_key = "name".into();
        }
        st.sort_desc = s.get("files.sort_desc").as_deref() == Some("1");
        st.show_hidden = s.get("files.show_hidden").as_deref() == Some("1");
    }
    g.set_visible(true);
    g.set_loading(true);
    g.set_error("".into());
    g.set_entries(ModelRc::new(VecModel::<FileRow>::from(Vec::new())));
    g.set_selection_mode(false);
    g.set_sel_count(0);
    g.set_sheet("".into());
    g.set_input_visible(false);
    g.set_search_visible(false);
    g.set_toast("".into());
    g.set_busy(false);
    g.set_cwd("/".into());
    g.set_cwd_name("根目录".into());
    g.set_summary("FILES · 读取中…".into());
    refresh_clipboard_ui(&ui, &state());
    let fp = ui.global::<FilePreview>();
    fp.set_visible(false);
    fp.set_edit_visible(false);
    fp.set_loading(false);
    fp.set_error("".into());
    crate::keyboard::cancel(&ui);
    pause_background_ui();
    tracing_or_log("文件 App → 打开");

    let last = device_monitor_settings::global().get("files.last_path").unwrap_or_default();
    let mut candidates = Vec::new();
    if last.starts_with('/') {
        candidates.push(last);
    }
    if !candidates.iter().any(|p| p == "/sdcard") {
        candidates.push("/sdcard".into());
    }
    if !candidates.iter().any(|p| p == "/") {
        candidates.push("/".into());
    }
    let first = candidates.remove(0);
    start_load(w, &ui, first, Some(candidates), true);
}

fn close(w: &Weak<App>) {
    let Some(ui) = w.upgrade() else { return };
    let g = ui.global::<FilesApp>();
    if !g.get_visible() {
        return;
    }
    if let Some(flag) = CANCEL.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        flag.store(true, Ordering::Relaxed);
    }
    {
        let mut st = state();
        st.load_gen += 1;
        st.preview_gen += 1;
        st.hex_gen += 1;
        st.search_gen += 1;
        THUMB_GEN.fetch_add(1, Ordering::Relaxed);
        close_all_overlays(&ui, &mut st);
        st.preview = None;
        st.edit = None;
        st.press = None;
        st.suppress_click = None;
    }
    g.set_visible(false);
    g.set_busy(false);
    g.set_toast("".into());
    g.set_loading(false);
    g.set_search_visible(false);
    g.set_input_visible(false);
    g.set_sheet("".into());
    crate::keyboard::cancel(&ui);
    tracing_or_log("文件 App → 关闭");
    resume_background_ui(w);
}

/// 统一 App 接口入口（注册表只引用这一项）。
pub(super) static APP: Files = Files;

pub(crate) struct Files;

impl PanelApp for Files {
    fn meta(&self) -> AppMeta {
        AppMeta::new("files", "文件", "本机存储 · 浏览管理", "files")
    }

    fn init(&self, app: &App, weak: Weak<App>, demo: bool) {
        install(app, weak, demo);
    }

    fn is_open(&self, ui: &App) -> bool {
        ui.global::<FilesApp>().get_visible()
    }

    fn open(&self, ui: &App) {
        ui.global::<FilesApp>().invoke_open();
    }

    fn force_close(&self, ui: &App) {
        if ui.global::<FilesApp>().get_visible() {
            close(&ui.as_weak());
        }
    }

    fn on_soft_key(&self, ui: &App, key: &str, _ctrl: bool, _alt: bool, _shift: bool) -> bool {
        keyboard_key(&ui.as_weak(), key);
        true
    }
}

// ────────────────────────── 提示 / 忙碌 ──────────────────────────

fn set_toast(ui: &App, text: impl Into<String>, error: bool) {
    let text: String = text.into();
    let text_ss: SharedString = text.clone().into();
    let gen_id = {
        let mut st = state();
        st.toast_gen += 1;
        st.toast_gen
    };
    let g = ui.global::<FilesApp>();
    g.set_toast(text_ss.clone());
    g.set_toast_error(error);
    let weak = ui.as_weak();
    slint::Timer::single_shot(Duration::from_millis(3600), move || {
        let Some(ui) = weak.upgrade() else { return };
        let mut st = state();
        if st.toast_gen == gen_id {
            ui.global::<FilesApp>().set_toast("".into());
            st.toast_gen += 1;
        }
        let _ = text;
    });
}

fn clear_toast(ui: &App) {
    let mut st = state();
    st.toast_gen += 1;
    drop(st);
    ui.global::<FilesApp>().set_toast("".into());
}

fn new_cancel() -> Arc<AtomicBool> {
    let flag = Arc::new(AtomicBool::new(false));
    *CANCEL.lock().unwrap_or_else(|e| e.into_inner()) = Some(flag.clone());
    flag
}

fn set_busy(ui: &App, text: impl Into<String>, cancelable: bool) -> Arc<AtomicBool> {
    let flag = new_cancel();
    let text: String = text.into();
    let g = ui.global::<FilesApp>();
    g.set_busy(true);
    g.set_busy_text(text.into());
    g.set_busy_cancel(cancelable);
    flag
}

fn set_busy_text(ui: &App, text: impl Into<String>) {
    let text: String = text.into();
    ui.global::<FilesApp>().set_busy_text(text.into());
}

fn finish_busy(ui: &App) {
    let g = ui.global::<FilesApp>();
    g.set_busy(false);
    g.set_busy_cancel(false);
    g.set_busy_text("".into());
    *CANCEL.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

// ────────────────────────── 目录加载 ──────────────────────────

fn sync_sort_ui(ui: &App, st: &State) {
    let g = ui.global::<FilesApp>();
    g.set_sort_key(st.sort_key.clone().into());
    g.set_sort_desc(st.sort_desc);
    g.set_show_hidden(st.show_hidden);
}

fn start_load(w: &Weak<App>, ui: &App, path: String, fallbacks: Option<Vec<String>>, clear: bool) {
    let path = if path.starts_with('/') { path } else { format!("/{path}") };
    let gen_id = {
        let mut st = state();
        st.load_gen += 1;
        let gen_id = st.load_gen;
        st.selection_mode = false;
        st.selection.clear();
        st.press = None;
        st.suppress_click = None;
        gen_id
    };
    let g = ui.global::<FilesApp>();
    g.set_loading(true);
    g.set_selection_mode(false);
    g.set_error("".into());
    if clear {
        g.set_entries(ModelRc::new(VecModel::<FileRow>::from(Vec::new())));
        g.set_cwd(path.clone().into());
        g.set_cwd_name(ops::base_name(&path).into());
        g.set_summary("FILES · 读取中…".into());
        THUMB_GEN.fetch_add(1, Ordering::Relaxed);
        clear_toast(ui);
    }
    let w2 = w.clone();
    let mut all = vec![path.clone()];
    if let Some(f) = fallbacks {
        all.extend(f);
    }
    spawn_named("files-load", move || {
        let be = backend();
        let mut last_err = String::new();
        let mut ok: Option<api::ListResult> = None;
        for cand in &all {
            match be.list(cand) {
                Ok(l) => {
                    ok = Some(l);
                    break;
                }
                Err(e) => last_err = e,
            }
        }
        let result = ok.ok_or(last_err);
        let w3 = w2.clone();
        let path_for_err = path.clone();
        let _ = w2.upgrade_in_event_loop(move |ui| {
            if state().load_gen != gen_id || !ui.global::<FilesApp>().get_visible() {
                return;
            }
            match result {
                Ok(list) => apply_loaded_list(&w3, &ui, list),
                Err(e) => apply_load_error(&ui, &path_for_err, &e),
            }
        });
    });
}

fn apply_loaded_list(w: &Weak<App>, ui: &App, list: api::ListResult) {
    {
        let mut st = state();
        st.cwd = list.path.clone();
        st.entries = list.entries;
        st.selection_mode = false;
        st.selection.clear();
        THUMB_GEN.fetch_add(1, Ordering::Relaxed);
        let _ = device_monitor_settings::global().set("files.last_path", &st.cwd);
        api::push_recent(&st.cwd);
        let g = ui.global::<FilesApp>();
        g.set_loading(false);
        g.set_error("".into());
        apply_view(ui, &mut st);
        sync_sort_ui(ui, &st);
    }
    kick_thumbs(w, ui);
}

fn apply_load_error(ui: &App, path: &str, err: &str) {
    let mut st = state();
    st.cwd = path.to_string();
    st.entries.clear();
    st.view.clear();
    st.selection.clear();
    st.selection_mode = false;
    THUMB_GEN.fetch_add(1, Ordering::Relaxed);
    let g = ui.global::<FilesApp>();
    g.set_loading(false);
    g.set_entries(ModelRc::new(VecModel::<FileRow>::from(Vec::new())));
    g.set_cwd(path.into());
    g.set_cwd_name(ops::base_name(path).into());
    g.set_summary("FILES · 读取失败".into());
    g.set_error(err.into());
    g.set_selection_mode(false);
    g.set_sel_count(0);
}

fn kick_thumbs(w: &Weak<App>, ui: &App) {
    let _ = ui;
    let gen_id = THUMB_GEN.load(Ordering::Relaxed);
    let candidates: Vec<(String, String)> = {
        let st = state();
        st.entries
            .iter()
            .filter(|e| {
                !e.is_dir && ops::classify(&e.name, false) == ops::KIND_IMAGE && !st.thumbs.contains_key(&e.path)
            })
            .map(|e| (e.path.clone(), e.name.clone()))
            .collect()
    };
    if candidates.is_empty() {
        return;
    }
    let w2 = w.clone();
    spawn_named("files-thumb", move || {
        let be = backend();
        for (path, _name) in candidates {
            if THUMB_GEN.load(Ordering::Relaxed) != gen_id {
                break;
            }
            let bytes = match be.thumb(&path, 240) {
                Ok(b) => b,
                Err(_) => continue,
            };
            if THUMB_GEN.load(Ordering::Relaxed) != gen_id {
                break;
            }
            let w3 = w2.clone();
            let _ = w3.upgrade_in_event_loop(move |ui| {
                if THUMB_GEN.load(Ordering::Relaxed) != gen_id || !ui.global::<FilesApp>().get_visible() {
                    return;
                }
                let fmt = hl::sniff_image_format(&bytes).or(Some("jpeg"));
                let Ok(img) = Image::load_from_data(&bytes, fmt) else { return };
                THUMB_IMAGES.with(|c| {
                    c.borrow_mut().insert(path.clone(), img.clone());
                });
                let mut st = state();
                st.thumbs.insert(path.clone(), bytes);
                st.thumb_order.push_back(path.clone());
                let mut evict: Vec<String> = Vec::new();
                while st.thumb_order.len() > THUMB_LIMIT {
                    if let Some(old) = st.thumb_order.pop_front() {
                        if old != path {
                            st.thumbs.remove(&old);
                            evict.push(old);
                        } else {
                            st.thumb_order.push_back(old);
                            break;
                        }
                    } else {
                        break;
                    }
                }
                if !evict.is_empty() {
                    THUMB_IMAGES.with(|c| {
                        let mut map = c.borrow_mut();
                        for old in &evict {
                            map.remove(old);
                        }
                    });
                }
                if let Some(idx) = st.view.iter().position(|e| e.path == path) {
                    let model = ui.global::<FilesApp>().get_entries();
                    if let Some(vm) = model.as_any().downcast_ref::<VecModel<FileRow>>()
                        && let Some(mut row) = vm.row_data(idx)
                    {
                        row.has_thumb = true;
                        row.thumb = img.clone();
                        vm.set_row_data(idx, row);
                    }
                }
            });
        }
    });
}

/// 文件操作完成后静默刷新当前目录；若搜索页打开则重跑搜索。
fn refresh_after_op(w: &Weak<App>) {
    let Some(ui) = w.upgrade() else { return };
    let cwd = state().cwd.clone();
    let search_visible = ui.global::<FilesApp>().get_search_visible();
    let mut st = state();
    st.load_gen += 1;
    let gen_id = st.load_gen;
    THUMB_GEN.fetch_add(1, Ordering::Relaxed);
    drop(st);
    let w2 = w.clone();
    spawn_named("files-reload", move || {
        let be = backend();
        let res = be.list(&cwd);
        let w3 = w2.clone();
        let _ = w2.upgrade_in_event_loop(move |ui| {
            if state().load_gen != gen_id || !ui.global::<FilesApp>().get_visible() {
                return;
            }
            if let Ok(list) = res {
                let mut st = state();
                st.cwd = list.path.clone();
                st.entries = list.entries;
                st.selection_mode = false;
                st.selection.clear();
                apply_view(&ui, &mut st);
                let g = ui.global::<FilesApp>();
                g.set_error("".into());
                drop(st);
                kick_thumbs(&w3, &ui);
            }
            if search_visible {
                rerun_search(ui.as_weak());
            }
        });
    });
}

fn back(w: &Weak<App>) {
    let Some(ui) = w.upgrade() else { return };
    if ui.global::<FilesApp>().get_busy() {
        return;
    }
    let cwd = { state().cwd.clone() };
    if cwd == "/" {
        // 根目录没有上一级：返回键只负责「上一级」，退出到桌面走顶栏「桌面」按钮
        return;
    }
    let parent = ops::parent_path(&cwd);
    start_load(w, &ui, parent, None, true);
}

// ────────────────────────── 底部面板 / 位置 ──────────────────────────

fn open_named_sheet(w: &Weak<App>, ui: &App, name: &str) {
    match name {
        "places" => {
            let _ = w;
            let cwd = { state().cwd.clone() };
            let crumbs = build_crumbs(&cwd);
            let places = build_places(&cwd);
            {
                let mut st = state();
                st.sheet = "places".into();
                let g = ui.global::<FilesApp>();
                g.set_crumbs(ModelRc::new(VecModel::from(crumbs)));
                g.set_places(ModelRc::new(VecModel::from(places)));
                g.set_sheet("places".into());
            }
        }
        "sort" => {
            let st = state();
            sync_sort_ui(ui, &st);
            let mut st = st;
            st.sheet = "sort".into();
            set_sheet(ui, "sort");
        }
        "new" => {
            state().sheet = "new".into();
            set_sheet(ui, "new");
        }
        _ => {
            state().sheet = name.to_string();
            set_sheet(ui, name);
        }
    }
}

fn build_crumbs(cwd: &str) -> Vec<FileCrumb> {
    let mut out = vec![FileCrumb { name: "根目录".into(), path: "/".into() }];
    if cwd != "/" {
        let mut cur = String::new();
        for seg in cwd.trim_matches('/').split('/') {
            if seg.is_empty() {
                continue;
            }
            cur.push('/');
            cur.push_str(seg);
            out.push(FileCrumb { name: seg.to_string().into(), path: cur.clone().into() });
        }
    }
    out
}

fn build_places(cwd: &str) -> Vec<FilePlace> {
    let be = backend();
    let demo = demo_mode();
    let mut places: Vec<FilePlace> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let candidates = [
        ("/", "根目录"),
        ("/root", "主目录"),
        ("/home", "用户目录"),
        ("/sdcard", "内部存储"),
        ("/storage/emulated/0", "Android 存储"),
        ("/tmp", "临时目录"),
        ("/mnt", "挂载目录"),
        ("/media", "媒体目录"),
        ("/data", "数据目录"),
        ("/etc", "配置目录"),
    ];
    for (path, title) in candidates {
        if let Ok(e) = be.stat(path)
            && e.is_dir
            && seen.insert(path.to_string())
        {
            places.push(FilePlace {
                title: title.into(),
                detail: path.into(),
                path: path.into(),
                kind: "place".into(),
            });
        }
    }
    if !demo && let Ok(txt) = std::fs::read_to_string("/proc/mounts") {
        for line in txt.lines() {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() < 3 {
                continue;
            }
            let dev = parts[0];
            let mount = parts[1];
            let fstype = parts[2].split('.').next().unwrap_or(parts[2]);
            if !dev.starts_with("/dev/") {
                continue;
            }
            if matches!(
                fstype,
                "proc"
                    | "sysfs"
                    | "tmpfs"
                    | "devtmpfs"
                    | "devpts"
                    | "cgroup"
                    | "cgroup2"
                    | "pstore"
                    | "debugfs"
                    | "tracefs"
                    | "securityfs"
                    | "configfs"
                    | "fusectl"
                    | "mqueue"
                    | "hugetlbfs"
                    | "autofs"
                    | "overlay"
                    | "squashfs"
            ) {
                continue;
            }
            let external = mount.starts_with("/mnt/")
                || mount.starts_with("/media/")
                || mount.starts_with("/run/media/")
                || mount.starts_with("/storage/");
            if !external || mount == "/storage/emulated" || seen.contains(mount) {
                continue;
            }
            if be.stat(mount).map(|e| e.is_dir).unwrap_or(false) {
                seen.insert(mount.to_string());
                let title = format!("外接存储 · {}", ops::base_name(mount));
                places.push(FilePlace {
                    title: title.into(),
                    detail: mount.into(),
                    path: mount.into(),
                    kind: "mount".into(),
                });
            }
        }
    }
    for p in api::recent_paths() {
        if p == cwd || seen.contains(&p) {
            continue;
        }
        if let Ok(e) = be.stat(&p)
            && e.is_dir
        {
            seen.insert(p.clone());
            places.push(FilePlace {
                title: format!("最近 · {}", ops::base_name(&p)).into(),
                detail: p.clone().into(),
                path: p.into(),
                kind: "recent".into(),
            });
        }
    }
    places.push(FilePlace {
        title: "前往路径…".into(),
        detail: "输入任意绝对路径".into(),
        path: "@goto".into(),
        kind: "goto".into(),
    });
    places
}

// ────────────────────────── 输入页 ──────────────────────────

fn action(id: &str, label: &str, detail: &str, tone: &str, enabled: bool) -> FileAction {
    FileAction {
        id: id.into(),
        label: label.into(),
        detail: detail.into(),
        tone: tone.into(),
        enabled,
    }
}

fn validate_input(mode: &InputMode, value: &str) -> Result<(), String> {
    match mode {
        InputMode::Mkdir | InputMode::NewFile | InputMode::NewText | InputMode::Rename { .. } => {
            ops::validate_name(value)
        }
        InputMode::Goto => {
            if value.is_empty() {
                return Err("请输入路径".into());
            }
            if !value.starts_with('/') {
                return Err("路径必须以 / 开头".into());
            }
            Ok(())
        }
        InputMode::Compress { format, .. } => {
            let name = ensure_archive_ext(value, format);
            ops::validate_name(&name)
        }
        InputMode::Find => {
            if value.is_empty() {
                Err("请输入关键词".into())
            } else {
                Ok(())
            }
        }
    }
}

fn ensure_archive_ext(value: &str, format: &str) -> String {
    let lower = value.to_ascii_lowercase();
    let suffix = format!(".{}", format.to_ascii_lowercase());
    if lower.ends_with(&suffix) {
        value.to_string()
    } else if lower.ends_with(".zip") || lower.ends_with(".7z") {
        // 用户写了别的压缩后缀：将后缀替换为当前格式
        let base = value.rsplit_once('.').map(|(b, _)| b).unwrap_or(value);
        format!("{base}{suffix}")
    } else {
        format!("{value}{suffix}")
    }
}

fn open_input(ui: &App, mode: InputMode) {
    let cwd = { state().cwd.clone() };
    let (title, hint, value, note, confirm, sel_start, sel_end): (&str, &str, String, String, &str, i32, i32) =
        match &mode {
            InputMode::Mkdir => ("新建文件夹", "文件夹名称", String::new(), format!("位置：{cwd}"), "创建", 0, 0),
            InputMode::NewFile => (
                "新建文件",
                "文件名（如 notes.txt）",
                String::new(),
                format!("位置：{cwd}"),
                "创建",
                0,
                0,
            ),
            InputMode::NewText => (
                "新建文本文件",
                "文件名（如 notes.txt）",
                String::new(),
                format!("位置：{cwd} · 创建后直接编辑"),
                "创建",
                0,
                0,
            ),
            InputMode::Goto => (
                "前往路径",
                "/sdcard/Download",
                cwd.clone(),
                "输入以 / 开头的绝对路径".into(),
                "前往",
                0,
                cwd.len() as i32,
            ),
            InputMode::Rename { from, parent } => {
                let name = ops::base_name(from);
                let ext = ops::extension(&name);
                let end = if ext.is_empty() { name.len() } else { name.len().saturating_sub(ext.len() + 1) };
                (
                    "重命名",
                    "新名称",
                    name,
                    format!("位置：{parent} · 默认选中主文件名"),
                    "确定",
                    0,
                    end as i32,
                )
            }
            InputMode::Compress { format, default_name, .. } => {
                let upper = format.to_uppercase();
                let title = if format == "zip" { "压缩为 ZIP" } else { "压缩为 7Z" };
                let default = ensure_archive_ext(default_name, format);
                let ext_len = format.len() + 1;
                (
                    title,
                    "压缩包文件名",
                    default.clone(),
                    format!("保存到：{cwd} · 格式 {upper}"),
                    "压缩",
                    0,
                    default.len().saturating_sub(ext_len) as i32,
                )
            }
            InputMode::Find => {
                let q = state().preview.as_ref().map(|p| p.find_query.clone()).unwrap_or_default();
                let name = state().preview.as_ref().map(|p| p.name.clone()).unwrap_or_default();
                (
                    "查找文本",
                    "要查找的关键词",
                    q.clone(),
                    format!("在 {name} 中查找"),
                    "查找",
                    0,
                    q.len() as i32,
                )
            }
        };
    let confirm_label: &'static str = match confirm {
        "创建" => "创建",
        "前往" => "前往",
        "确定" => "确定",
        "压缩" => "压缩",
        "查找" => "查找",
        _ => "确定",
    };
    let valid = !value.is_empty() && validate_input(&mode, &value).is_ok();
    let err = if value.is_empty() { String::new() } else { validate_input(&mode, &value).err().unwrap_or_default() };
    let mut st = state();
    st.sheet.clear();
    st.input = Some(InputState { mode, value: value.clone() });
    drop(st);
    let g = ui.global::<FilesApp>();
    g.set_sheet("".into());
    g.set_input_visible(true);
    g.set_input_title(title.into());
    g.set_input_hint(hint.into());
    g.set_input_value(value.clone().into());
    g.set_input_note(note.into());
    g.set_input_error(err.into());
    g.set_input_confirm_label(confirm_label.into());
    g.set_input_valid(valid);
    g.set_input_sel_start(sel_start);
    g.set_input_sel_end(sel_end);
    g.set_input_focus_seq(g.get_input_focus_seq() + 1);
    crate::keyboard::reset(ui, crate::keyboard::Variant::Input);
}

fn close_input(ui: &App) {
    let mut st = state();
    st.input = None;
    drop(st);
    ui.global::<FilesApp>().set_input_visible(false);
    crate::keyboard::cancel(ui);
}

fn input_changed(ui: &App, text: &str) {
    let mut st = state();
    let Some(input) = st.input.as_mut() else { return };
    input.value = text.to_string();
    let mode = input.mode.clone();
    let value = input.value.clone();
    drop(st);
    let valid = !value.is_empty() && validate_input(&mode, &value).is_ok();
    let err = if value.is_empty() { String::new() } else { validate_input(&mode, &value).err().unwrap_or_default() };
    let g = ui.global::<FilesApp>();
    g.set_input_value(value.into());
    g.set_input_valid(valid);
    g.set_input_error(err.into());
}

fn input_confirm(w: &Weak<App>, ui: &App) {
    let (mode, value) = {
        let st = state();
        let Some(input) = st.input.as_ref() else { return };
        (input.mode.clone(), input.value.clone())
    };
    if let Err(e) = validate_input(&mode, &value) {
        ui.global::<FilesApp>().set_input_error(e.into());
        ui.global::<FilesApp>().set_input_valid(false);
        return;
    }
    match mode {
        InputMode::Mkdir | InputMode::NewFile | InputMode::NewText => {
            start_create(w, ui, mode, value);
        }
        InputMode::Rename { from, parent } => {
            let new_name = value;
            let to = ops::join_path(&parent, &new_name);
            let from_path = from.clone();
            close_input(ui);
            start_rename(w, ui, from_path, to, false);
        }
        InputMode::Goto => {
            let path = ops::normalize_path(&value);
            close_input(ui);
            start_load(w, ui, path, None, true);
        }
        InputMode::Compress { entries, format, .. } => {
            let final_name = ensure_archive_ext(&value, &format);
            let output = ops::join_path(&state().cwd, &final_name);
            close_input(ui);
            start_prepare_compress(w, ui, entries, format, output);
        }
        InputMode::Find => {
            let mut st = state();
            let Some(p) = st.preview.as_mut() else {
                close_input(ui);
                return;
            };
            p.find_query = value.clone();
            p.matches = hl::find_matches(&p.visual, &p.find_query);
            p.find_cur = 0;
            let has = !p.matches.is_empty();
            if has {
                let row = p.matches[0].0;
                p.top = row.saturating_sub(PREVIEW_VISIBLE_ROWS / 3);
            }
            let info = if has {
                format!("1 / {}", p.matches.len())
            } else if p.find_query.is_empty() {
                "".into()
            } else {
                "0 / 0".into()
            };
            let (active, fq) = (!p.find_query.is_empty(), p.find_query.clone());
            render_text_window(ui, p);
            drop(st);
            let fp = ui.global::<FilePreview>();
            fp.set_find_active(active);
            fp.set_find_query(fq.into());
            fp.set_find_info(info.into());
            let mut st = state();
            st.input = None;
            drop(st);
            ui.global::<FilesApp>().set_input_visible(false);
            crate::keyboard::cancel(ui);
        }
    }
}

// ────────────────────────── 搜索页 ──────────────────────────

fn open_search(ui: &App) {
    let mut st = state();
    st.sheet.clear();
    st.input = None;
    st.search = Some(SearchState { query: String::new(), recursive: false, results: Vec::new() });
    st.search_gen += 1;
    let n = st.entries.len();
    drop(st);
    let g = ui.global::<FilesApp>();
    g.set_sheet("".into());
    g.set_input_visible(false);
    g.set_search_visible(true);
    g.set_search_query("".into());
    g.set_search_recursive(false);
    g.set_search_scanning(false);
    g.set_search_status(format!("当前目录 · 共 {n} 项").into());
    g.set_search_results(ModelRc::new(VecModel::<FileRow>::from(Vec::new())));
    g.set_search_focus_seq(g.get_search_focus_seq() + 1);
    crate::keyboard::reset(ui, crate::keyboard::Variant::Input);
}

fn close_search(ui: &App) {
    let mut st = state();
    st.search = None;
    st.search_gen += 1;
    drop(st);
    let g = ui.global::<FilesApp>();
    g.set_search_visible(false);
    g.set_search_scanning(false);
    g.set_search_status("".into());
    g.set_search_results(ModelRc::new(VecModel::<FileRow>::from(Vec::new())));
    crate::keyboard::cancel(ui);
}

fn search_changed(w: &Weak<App>, ui: &App, text: &str) {
    let (root, recursive, show_hidden, gen_id, query) = {
        let mut st = state();
        let show_hidden = st.show_hidden;
        let root = st.cwd.clone();
        let Some(s) = st.search.as_mut() else { return };
        s.query = text.to_string();
        let recursive = s.recursive;
        let query = s.query.clone();
        st.search_gen += 1;
        let gen_id = st.search_gen;
        (root, recursive, show_hidden, gen_id, query)
    };
    if query.is_empty() {
        let count = {
            let mut st = state();
            if let Some(s) = st.search.as_mut() {
                s.results.clear();
            }
            st.entries.len()
        };
        let g = ui.global::<FilesApp>();
        g.set_search_query(query.into());
        g.set_search_results(ModelRc::new(VecModel::<FileRow>::from(Vec::new())));
        g.set_search_scanning(false);
        g.set_search_status(format!("当前目录 · 共 {count} 项").into());
        return;
    }
    if !recursive {
        let (rows, count) = {
            let mut st = state();
            let query_low = query.to_lowercase();
            let entries: Vec<Entry> = st
                .entries
                .iter()
                .filter(|e| (show_hidden || !e.name.starts_with('.')) && e.name.to_lowercase().contains(&query_low))
                .cloned()
                .collect();
            let rows: Vec<FileRow> = entries
                .iter()
                .map(|e| {
                    let meta = format!("当前目录 · {}", compute_meta(e));
                    let mut row = build_row(e, &st, Some(&meta));
                    row.selected = false;
                    row
                })
                .collect();
            let count = entries.len();
            if let Some(s) = st.search.as_mut() {
                s.results = entries;
            }
            (rows, count)
        };
        let g = ui.global::<FilesApp>();
        g.set_search_query(query.into());
        g.set_search_scanning(false);
        g.set_search_results(ModelRc::new(VecModel::from(rows)));
        g.set_search_status(format!("匹配 {count} 项").into());
        return;
    }
    {
        let g = ui.global::<FilesApp>();
        g.set_search_query(query.clone().into());
        g.set_search_scanning(true);
        g.set_search_status("准备搜索…".into());
        g.set_search_results(ModelRc::new(VecModel::<FileRow>::from(Vec::new())));
    }
    let w2 = w.clone();
    spawn_named("files-search", move || {
        std::thread::sleep(Duration::from_millis(240));
        if state().search_gen != gen_id {
            return;
        }
        let be = backend();
        let flag = Arc::new(AtomicBool::new(false));
        let flag2 = flag.clone();
        let mut last = Instant::now();
        let w3 = w2.clone();
        let root_for_cb = root.clone();
        let outcome = ops::search_tree(be, &root, &query, &flag, &mut |visited, dir| {
            if state().search_gen != gen_id {
                flag2.store(true, Ordering::Relaxed);
                return;
            }
            if last.elapsed() >= Duration::from_millis(350) {
                last = Instant::now();
                let text = format!("已扫描 {visited} 项 · {}", ops::base_name(dir));
                let w4 = w3.clone();
                let _ = w3.upgrade_in_event_loop(move |ui| {
                    let _ = &w4;
                    if state().search_gen == gen_id && ui.global::<FilesApp>().get_search_visible() {
                        ui.global::<FilesApp>().set_search_status(text.into());
                    }
                });
            }
        });
        let _ = root_for_cb;
        let _ = w2.upgrade_in_event_loop(move |ui| {
            if state().search_gen != gen_id || !ui.global::<FilesApp>().get_search_visible() {
                return;
            }
            let mut filtered: Vec<Entry> =
                outcome.results.into_iter().filter(|e| show_hidden || !e.name.starts_with('.')).collect();
            if !show_hidden && !filtered.is_empty() {
                filtered.retain(|e| !e.path.split('/').any(|seg| seg.starts_with('.') && seg.len() > 1 && seg != ".."));
            }
            let count = filtered.len();
            let rows: Vec<FileRow> = {
                let mut st = state();
                let rows: Vec<FileRow> = filtered
                    .iter()
                    .map(|e| {
                        let parent = ops::parent_path(&e.path);
                        let base = root.trim_end_matches('/');
                        let rel = if parent == root {
                            "当前目录".to_string()
                        } else {
                            parent.strip_prefix(&format!("{base}/")).unwrap_or(&parent).to_string()
                        };
                        let meta = format!("{rel} · {}", compute_meta(e));
                        let mut row = build_row(e, &st, Some(&meta));
                        row.selected = false;
                        row
                    })
                    .collect();
                if let Some(s) = st.search.as_mut() {
                    s.results = filtered;
                }
                rows
            };
            let status = if outcome.truncated {
                format!("找到 {count} 项（结果过多，已截断）")
            } else {
                format!("找到 {count} 项")
            };
            let g = ui.global::<FilesApp>();
            g.set_search_results(ModelRc::new(VecModel::from(rows)));
            g.set_search_scanning(false);
            g.set_search_status(status.into());
        });
    });
}

fn rerun_search(w: Weak<App>) {
    let Some(ui) = w.upgrade() else { return };
    if !ui.global::<FilesApp>().get_search_visible() {
        return;
    }
    let query = state().search.as_ref().map(|s| s.query.clone()).unwrap_or_default();
    search_changed(&w, &ui, &query);
}

// ────────────────────────── 属性 / 确认 / 操作面板 ──────────────────────────

fn build_props(e: &Entry) -> Vec<FilePropRow> {
    let kind = ops::classify(&e.name, e.is_dir);
    let size =
        if e.is_dir { "—".to_string() } else { format!("{}（{} 字节）", ops::format_size(e.size), e.size) };
    vec![
        FilePropRow { label: "名称".into(), value: e.name.clone().into(), mono: false },
        FilePropRow { label: "完整路径".into(), value: e.path.clone().into(), mono: true },
        FilePropRow { label: "类型".into(), value: kind_label(kind).into(), mono: false },
        FilePropRow { label: "大小".into(), value: size.into(), mono: false },
        FilePropRow {
            label: "修改时间".into(),
            value: ops::format_datetime_full(e.modified).into(),
            mono: true,
        },
        FilePropRow { label: "权限".into(), value: e.mode.clone().into(), mono: true },
        FilePropRow {
            label: "属主".into(),
            value: format!("{}:{}", e.owner, e.group).into(),
            mono: true,
        },
        FilePropRow {
            label: "符号链接".into(),
            value: if e.is_symlink { "是" } else { "否" }.into(),
            mono: false,
        },
    ]
}

fn show_props_sheet(ui: &App, props: Vec<FilePropRow>) {
    {
        let mut st = state();
        st.sheet = "props".into();
    }
    let g = ui.global::<FilesApp>();
    g.set_props(ModelRc::new(VecModel::from(props)));
    g.set_sheet("props".into());
}

fn open_delete_confirm(ui: &App, entries: Vec<Entry>) {
    if entries.is_empty() {
        return;
    }
    let count = entries.len();
    let names: Vec<&str> = entries.iter().take(5).map(|e| e.name.as_str()).collect();
    let mut list = names.join("、");
    if count > names.len() {
        list.push_str(&format!(" 等 {} 项", count));
    }
    let has_dir = entries.iter().any(|e| e.is_dir);
    let mut body = format!("将永久删除：\n{list}\n\n");
    if has_dir {
        body.push_str("其中包含文件夹，会连同内部全部内容一起递归删除。\n");
    }
    body.push_str("此操作不可恢复。");
    state().pending_delete = entries;
    {
        let mut st = state();
        st.sheet = "confirm".into();
        st.confirm_id = "delete".into();
    }
    let g = ui.global::<FilesApp>();
    g.set_confirm_title(format!("删除 {count} 项？").into());
    g.set_confirm_body(body.into());
    g.set_confirm_label("永久删除".into());
    g.set_confirm_danger(true);
    g.set_sheet("confirm".into());
}

fn open_entry_actions(ui: &App, entry: &Entry, from_preview: bool) {
    let kind = ops::classify(&entry.name, entry.is_dir);
    let mut actions = Vec::new();
    if !from_preview {
        actions.push(action(
            "open",
            if entry.is_dir { "打开" } else { "预览" },
            if entry.is_dir { "进入此文件夹" } else { "打开文件预览" },
            "accent",
            true,
        ));
    }
    if entry.is_dir {
        actions.push(action("open", "打开", "进入此文件夹", "accent", true));
    }
    actions.push(action("rename", "重命名", "修改名称（默认保留扩展名）", "default", true));
    actions.push(action("copy", "复制", "加入剪贴板，前往目标目录后粘贴", "default", true));
    actions.push(action("cut", "移动", "加入剪贴板，前往目标目录后粘贴", "default", true));
    actions.push(action(
        "compress-zip",
        "压缩为 ZIP",
        "在当前目录生成 .zip 压缩包",
        "default",
        true,
    ));
    actions.push(action("compress-7z", "压缩为 7Z", "在当前目录生成 .7z 压缩包", "default", true));
    if kind == ops::KIND_ARCHIVE && ops::extractable_archive(&entry.name) {
        actions.push(action("extract", "解压…", "解压到当前目录或新建子文件夹", "accent", true));
    }
    if entry.is_dir {
        actions.push(action("dirsize", "统计文件夹大小", "递归统计文件数与占用空间", "default", true));
    }
    actions.push(action("props", "属性", "查看大小、权限、修改时间等", "default", true));
    actions.push(action("delete", "删除", "永久删除，不可恢复", "danger", true));

    let meta = format!("{} · {}", kind_label(kind), compute_meta(entry));
    {
        let mut st = state();
        st.action_ctx = Some(ActionCtx::Entry { entry: entry.clone(), from_preview });
        st.sheet = "actions".into();
    }
    let g = ui.global::<FilesApp>();
    g.set_sheet_entry_name(entry.name.clone().into());
    g.set_sheet_entry_meta(meta.into());
    g.set_sheet_actions(ModelRc::new(VecModel::from(actions)));
    g.set_sheet("actions".into());
}

fn open_preview_menu(ui: &App, entry: &Entry, preview_kind: &str) {
    let kind = ops::classify(&entry.name, entry.is_dir);
    let mut actions = Vec::new();
    if kind == ops::KIND_ARCHIVE && ops::extractable_archive(&entry.name) {
        actions.push(action("extract", "解压…", "解压到当前目录或新建子文件夹", "accent", true));
    }
    if preview_kind != "hex" {
        actions.push(action("preview-hex", "十六进制查看", "按偏移查看原始字节", "default", true));
    }
    actions.push(action("props", "属性", "查看权限、修改时间等", "default", true));
    actions.push(action("rename", "重命名", "修改名称", "default", true));
    actions.push(action("delete", "删除", "永久删除，不可恢复", "danger", true));
    {
        let mut st = state();
        st.action_ctx = Some(ActionCtx::Entry { entry: entry.clone(), from_preview: true });
        st.sheet = "actions".into();
    }
    let meta = format!("{} · {}", kind_label(kind), compute_meta(entry));
    let g = ui.global::<FilesApp>();
    g.set_sheet_entry_name(entry.name.clone().into());
    g.set_sheet_entry_meta(meta.into());
    g.set_sheet_actions(ModelRc::new(VecModel::from(actions)));
    g.set_sheet("actions".into());
}

fn compress_default_name(entries: &[Entry], format: &str, cwd: &str) -> String {
    let base = if entries.len() == 1 { ops::archive_stem(&entries[0].name) } else { ops::base_name(cwd) };
    let base = if base.is_empty() { "archive".to_string() } else { base };
    ensure_archive_ext(&base, format)
}

fn switch_clipboard(w: &Weak<App>, ui: &App, entries: Vec<Entry>, mode: ClipMode) {
    if entries.is_empty() {
        return;
    }
    let mut st = state();
    st.clipboard = Some(Clipboard { mode, entries: entries.clone() });
    st.sheet.clear();
    st.action_ctx = None;
    if st.selection_mode {
        st.selection_mode = false;
        st.selection.clear();
        update_selection_ui(ui, &st);
    }
    refresh_clipboard_ui(ui, &st);
    let _ = w;
    set_sheet(ui, "");
    set_toast(
        ui,
        format!(
            "已{} {} 项，前往目标目录后点「粘贴到此」",
            if mode == ClipMode::Copy { "复制" } else { "剪切" },
            entries.len()
        ),
        false,
    );
}

fn run_action(w: &Weak<App>, ui: &App, id: &str) {
    match id {
        "new-dir" => {
            open_input(ui, InputMode::Mkdir);
            return;
        }
        "new-file" => {
            open_input(ui, InputMode::NewFile);
            return;
        }
        "new-text" => {
            open_input(ui, InputMode::NewText);
            return;
        }
        "extract-go" => {
            start_extract(w, ui);
            return;
        }
        "cancel-sheet" => {
            state().sheet.clear();
            set_sheet(ui, "");
            return;
        }
        "conflict-overwrite" | "conflict-rename" => {
            let ctx = { state().action_ctx.clone() };
            if let Some(ActionCtx::ConflictPaste { entries, mode, target_dir }) = ctx {
                let overwrite = id == "conflict-overwrite";
                let items: Vec<(Entry, String)> = entries
                    .into_iter()
                    .map(|(e, alt)| {
                        let name = if overwrite { e.name.clone() } else { alt };
                        (e, name)
                    })
                    .collect();
                execute_paste(w, ui, items, mode, target_dir, overwrite);
            }
            return;
        }
        _ => {}
    }
    let ctx = { state().action_ctx.clone() };
    let Some(ctx) = ctx else {
        // 未绑定上下文的面板动作
        return;
    };
    match ctx {
        ActionCtx::Entry { entry, from_preview } => match id {
            "open" => {
                close_sheet_only(ui);
                if entry.is_dir {
                    start_load(w, ui, entry.path.clone(), None, true);
                } else {
                    open_preview(w, ui, &entry.path);
                }
            }
            "rename" => {
                let parent = ops::parent_path(&entry.path);
                open_input(ui, InputMode::Rename { from: entry.path.clone(), parent });
            }
            "copy" => switch_clipboard(w, ui, vec![entry], ClipMode::Copy),
            "cut" => switch_clipboard(w, ui, vec![entry], ClipMode::Cut),
            "compress-zip" | "compress-7z" => {
                let format = if id == "compress-zip" { "zip" } else { "7z" };
                let cwd = state().cwd.clone();
                let default = compress_default_name(std::slice::from_ref(&entry), format, &cwd);
                open_input(
                    ui,
                    InputMode::Compress { entries: vec![entry], format: format.into(), default_name: default },
                );
            }
            "extract" => {
                close_sheet_only(ui);
                open_extract_sheet(ui, entry);
            }
            "dirsize" => {
                close_sheet_only(ui);
                run_dirsize(w, ui, &entry.path);
            }
            "props" => {
                close_sheet_only(ui);
                show_props_sheet(ui, build_props(&entry));
            }
            "delete" => {
                close_sheet_only(ui);
                open_delete_confirm(ui, vec![entry]);
            }
            "preview-hex" => {
                close_sheet_only(ui);
                preview_force_hex(w, ui, &entry);
            }
            "edit" => {
                close_sheet_only(ui);
                start_edit_open(w, ui);
            }
            other => {
                let _ = (from_preview, other);
            }
        },
        ActionCtx::Selection { entries } => match id {
            "compress-zip" | "compress-7z" => {
                let format = if id == "compress-zip" { "zip" } else { "7z" };
                let cwd = state().cwd.clone();
                let default = compress_default_name(&entries, format, &cwd);
                open_input(
                    ui,
                    InputMode::Compress { entries, format: format.into(), default_name: default },
                );
            }
            "dirsize" => {
                if let Some(e) = entries.first() {
                    let path = e.path.clone();
                    close_sheet_only(ui);
                    run_dirsize(w, ui, &path);
                }
            }
            "props" => {
                if let Some(e) = entries.first() {
                    close_sheet_only(ui);
                    show_props_sheet(ui, build_props(e));
                }
            }
            "deselect" => {
                close_sheet_only(ui);
                let mut st = state();
                st.selection_mode = false;
                st.selection.clear();
                update_selection_ui(ui, &st);
            }
            _ => {}
        },
        ActionCtx::ConflictPaste { .. } => {}
    }
}

fn close_sheet_only(ui: &App) {
    let mut st = state();
    st.sheet.clear();
    st.action_ctx = None;
    st.confirm_id.clear();
    drop(st);
    set_sheet(ui, "");
}

// ────────────────────────── 确认执行 ──────────────────────────

fn confirm_ok(w: &Weak<App>, ui: &App, id: &str) {
    let id = id.to_string();
    match id.as_str() {
        "delete" => {
            let entries = { std::mem::take(&mut state().pending_delete) };
            clear_confirm(ui);
            start_delete(w, ui, entries);
        }
        "rename-overwrite" => {
            let pending = { state().pending_rename.take() };
            clear_confirm(ui);
            if let Some((from, to)) = pending {
                start_rename_inner(w, ui, from, to, true);
            }
        }
        "compress-overwrite" => {
            let pending = { state().pending_compress.take() };
            clear_confirm(ui);
            if let Some((entries, format, output)) = pending {
                start_compress(w, ui, entries, format, output);
            }
        }
        "edit-unsaved" => {
            clear_confirm(ui);
            finish_edit_close(w, ui);
        }
        "edit-conflict" => {
            clear_confirm(ui);
            force_save_editor(w, ui);
        }
        _ => {
            clear_confirm(ui);
        }
    }
}

fn clear_confirm(ui: &App) {
    let mut st = state();
    st.confirm_id.clear();
    st.sheet.clear();
    set_sheet(ui, "");
}

// ────────────────────────── 粘贴 ──────────────────────────

fn paste_clipboard(w: &Weak<App>, ui: &App) {
    let (clip, target_dir, existing): (Option<Clipboard>, String, HashSet<String>) = {
        let st = state();
        (
            st.clipboard.clone(),
            st.cwd.clone(),
            st.entries.iter().map(|e| e.name.clone()).collect(),
        )
    };
    let Some(clip) = clip else { return };
    let entries: Vec<Entry> = clip
        .entries
        .into_iter()
        .filter(|e| {
            let dst = ops::join_path(&target_dir, &e.name);
            dst != e.path
        })
        .collect();
    if entries.is_empty() {
        set_toast(ui, "目标就是源目录，无需粘贴", false);
        return;
    }
    let conflict = entries.iter().any(|e| existing.contains(&e.name));
    let mode = clip.mode;
    if !conflict {
        let items: Vec<(Entry, String)> = entries
            .into_iter()
            .map(|e| {
                let n = e.name.clone();
                (e, n)
            })
            .collect();
        execute_paste(w, ui, items, mode, target_dir, false);
        return;
    }
    // 计算自动重命名方案（冲突者变为 name (1)）
    let mut names: HashSet<String> = existing.clone();
    let mut plans: Vec<(Entry, String)> = Vec::new();
    for e in entries {
        let chosen =
            if names.contains(&e.name) { ops::auto_rename(&e.name, |n| names.contains(n)) } else { e.name.clone() };
        names.insert(chosen.clone());
        plans.push((e, chosen));
    }
    {
        let mut st = state();
        st.action_ctx = Some(ActionCtx::ConflictPaste { entries: plans, mode, target_dir });
        st.sheet = "actions".into();
    }
    let actions = vec![
        action(
            "conflict-overwrite",
            "覆盖替换",
            "用剪贴板项目覆盖同名文件/目录",
            "danger",
            true,
        ),
        action(
            "conflict-rename",
            "保留两者（自动重命名）",
            "重名项追加 (1)、(2)… 后粘贴",
            "accent",
            true,
        ),
        action("cancel-sheet", "取消", "返回列表，剪贴板保持不变", "default", true),
    ];
    let g = ui.global::<FilesApp>();
    g.set_sheet_entry_name("目标已存在同名项目".into());
    g.set_sheet_entry_meta(format!("粘贴到 {}", state().cwd).into());
    g.set_sheet_actions(ModelRc::new(VecModel::from(actions)));
    g.set_sheet("actions".into());
}

fn clear_clipboard_state(ui: &App) {
    let mut st = state();
    st.clipboard = None;
    st.action_ctx = None;
    st.sheet.clear();
    refresh_clipboard_ui(ui, &st);
    set_sheet(ui, "");
}

fn execute_paste(
    w: &Weak<App>,
    ui: &App,
    items: Vec<(Entry, String)>,
    mode: ClipMode,
    target_dir: String,
    overwrite: bool,
) {
    clear_clipboard_state(ui);
    let label = if mode == ClipMode::Copy { "复制" } else { "移动" };
    let busy = set_busy(ui, format!("正在{label} {} 项…", items.len()), true);
    let w2 = w.clone();
    let cancel = busy;
    spawn_named("files-paste", move || {
        let be = backend();
        let mut ok = 0usize;
        let mut failed = 0usize;
        let mut first_err = String::new();
        let mut skipped_links = 0u64;
        let mut files = 0u64;
        let mut bytes = 0u64;
        let mut last = Instant::now();
        let mut cancelled = false;
        for (entry, name) in items {
            if cancel.load(Ordering::Relaxed) {
                cancelled = true;
                break;
            }
            let target = ops::join_path(&target_dir, &name);
            if entry.is_dir && ops::is_inside(&target, &entry.path) {
                failed += 1;
                if first_err.is_empty() {
                    first_err = format!("{}：不能复制或移动到自身子目录", entry.name);
                }
                continue;
            }
            if mode == ClipMode::Cut
                && overwrite
                && target != entry.path
                && let Ok(st) = be.stat(&target)
                && (st.is_dir || entry.is_dir)
            {
                let _ = be.delete(&target, true);
            }
            let base_files = files;
            let base_bytes = bytes;
            let w3 = w2.clone();
            let cancel2 = cancel.clone();
            let mut progress = |p: &ops::OpProgress| {
                if last.elapsed() < Duration::from_millis(200) {
                    return;
                }
                last = Instant::now();
                let text = format!(
                    "正在{label} · 已完成 {} 个文件 · {}\n{}",
                    base_files + p.files,
                    ops::format_size(base_bytes + p.bytes),
                    p.current
                );
                let w4 = w3.clone();
                let _ = w3.upgrade_in_event_loop(move |ui| {
                    let _ = &w4;
                    if ui.global::<FilesApp>().get_busy() {
                        set_busy_text(&ui, text);
                    }
                });
            };
            let res = if mode == ClipMode::Copy {
                ops::copy_tree(be, &entry.path, &target, &cancel2, &mut progress)
            } else {
                ops::move_entry(be, &entry.path, &target, &cancel2, &mut progress)
            };
            match res {
                Ok(stats) => {
                    files += stats.files;
                    bytes += stats.bytes;
                    skipped_links += stats.skipped_links;
                    if stats.errors > 0 {
                        failed += 1;
                        if first_err.is_empty() {
                            first_err = format!("{}（{} 个子项失败）", entry.name, stats.errors);
                        }
                    } else {
                        ok += 1;
                    }
                }
                Err(e) => {
                    if e.contains("取消") {
                        cancelled = true;
                        break;
                    }
                    failed += 1;
                    if first_err.is_empty() {
                        first_err = format!("{}：{e}", entry.name);
                    }
                }
            }
        }
        let w4 = w2.clone();
        let _ = w2.upgrade_in_event_loop(move |ui| {
            finish_busy(&ui);
            if !ui.global::<FilesApp>().get_visible() {
                return;
            }
            let mut msg = if cancelled {
                "已取消（已写入部分文件）".to_string()
            } else if failed == 0 {
                format!("已{label} {ok} 项")
            } else if ok == 0 {
                format!("{label}失败：{first_err}")
            } else {
                format!("{label}完成：成功 {ok} 项，失败 {failed} 项（{first_err}）")
            };
            if skipped_links > 0 {
                msg.push_str(&format!(" · 跳过 {skipped_links} 个符号链接"));
            }
            set_toast(&ui, msg, failed > 0 && ok == 0);
            refresh_after_op(&w4);
        });
    });
}

// ────────────────────────── 新建 / 重命名 ──────────────────────────

fn start_create(w: &Weak<App>, _ui: &App, mode: InputMode, value: String) {
    let parent = { state().cwd.clone() };
    let target = ops::join_path(&parent, &value);
    let w2 = w.clone();
    let mode_c = mode.clone();
    spawn_named("files-create", move || {
        let be = backend();
        let res: Result<&'static str, String> = (|| {
            if be.stat(&target).is_ok() {
                return Err("已存在同名文件或文件夹".into());
            }
            match mode_c {
                InputMode::Mkdir => be.mkdir(&target).map(|_| "已创建文件夹"),
                InputMode::NewFile => be.write(&target, "", true, None).map(|_| "已创建空白文件"),
                InputMode::NewText => be.write(&target, "", true, None).map(|_| "已创建文本文件"),
                _ => Ok("已创建"),
            }
        })();
        let w3 = w2.clone();
        let target_c = target.clone();
        let want_edit = matches!(mode_c, InputMode::NewText);
        let _ = w2.upgrade_in_event_loop(move |ui| {
            match res {
                Ok(msg) => {
                    close_input(&ui);
                    set_toast(&ui, format!("{msg}：{}", ops::base_name(&target_c)), false);
                    refresh_after_op(&w3);
                    if want_edit {
                        let mut st = state();
                        st.auto_edit = true;
                        drop(st);
                        open_preview(&w3, &ui, &target_c);
                    }
                }
                Err(e) => {
                    // 保留输入页，显示错误便于改名重试
                    let g = ui.global::<FilesApp>();
                    g.set_input_error(e.into());
                    g.set_input_valid(false);
                }
            }
        });
    });
}

fn start_rename(w: &Weak<App>, ui: &App, from: String, to: String, overwrite: bool) {
    // 同名无操作
    if from == to {
        return;
    }
    start_rename_inner(w, ui, from, to, overwrite);
}

fn start_rename_inner(w: &Weak<App>, ui: &App, from: String, to: String, overwrite: bool) {
    let _ = ui;
    let w2 = w.clone();
    spawn_named("files-rename", move || {
        let be = backend();
        let res: Result<bool, String> = (|| {
            if !overwrite && be.stat(&to).is_ok() {
                return Ok(true); // 冲突
            }
            be.rename(&from, &to)?;
            Ok(false)
        })();
        let w3 = w2.clone();
        let from_c = from.clone();
        let to_c = to.clone();
        let _ = w2.upgrade_in_event_loop(move |ui| {
            if !ui.global::<FilesApp>().get_visible() {
                return;
            }
            match res {
                Ok(false) => {
                    if ui.global::<FilePreview>().get_visible() {
                        close_preview(&ui);
                    }
                    {
                        let mut st = state();
                        st.pending_rename = None;
                        st.sheet.clear();
                        st.confirm_id.clear();
                    }
                    set_sheet(&ui, "");
                    set_toast(&ui, format!("已重命名为 {}", ops::base_name(&to_c)), false);
                    let cwd = state().cwd.clone();
                    if cwd == ops::parent_path(&from_c) {
                        refresh_after_op(&w3);
                    } else if ui.global::<FilesApp>().get_search_visible() {
                        rerun_search(w3.clone());
                    }
                }
                Ok(true) => {
                    {
                        let mut st = state();
                        st.pending_rename = Some((from_c.clone(), to_c.clone()));
                        st.sheet = "confirm".into();
                        st.confirm_id = "rename-overwrite".into();
                    }
                    let g = ui.global::<FilesApp>();
                    g.set_confirm_title("覆盖同名项目？".into());
                    g.set_confirm_body(
                        format!(
                            "目标位置已存在「{}」。\n\n继续将用源项目覆盖它；若目标是文件夹，可能合并或失败。",
                            ops::base_name(&to_c)
                        )
                        .into(),
                    );
                    g.set_confirm_label("覆盖替换".into());
                    g.set_confirm_danger(true);
                    g.set_sheet("confirm".into());
                }
                Err(e) => {
                    set_toast(&ui, format!("重命名失败：{e}"), true);
                }
            }
        });
    });
}

// ────────────────────────── 删除 ──────────────────────────

fn start_delete(w: &Weak<App>, ui: &App, entries: Vec<Entry>) {
    let busy = set_busy(ui, format!("正在删除 {} 项…", entries.len()), false);
    let _ = busy;
    let w2 = w.clone();
    spawn_named("files-delete", move || {
        let be = backend();
        let mut ok = 0usize;
        let mut errs: Vec<String> = Vec::new();
        for e in &entries {
            if ui_busy_cancelled() {
                break;
            }
            match be.delete(&e.path, true) {
                Ok(()) => ok += 1,
                Err(err) => errs.push(format!("{}：{err}", e.name)),
            }
        }
        let w3 = w2.clone();
        let entries_c = entries.clone();
        let _ = w2.upgrade_in_event_loop(move |ui| {
            finish_busy(&ui);
            if !ui.global::<FilesApp>().get_visible() {
                return;
            }
            if ui.global::<FilePreview>().get_visible() {
                let cur = state().preview.as_ref().map(|p| p.path.clone());
                if let Some(cur) = cur
                    && entries_c.iter().any(|e| cur == e.path || cur.starts_with(&format!("{}/", e.path)))
                {
                    close_preview(&ui);
                }
            }
            if errs.is_empty() {
                set_toast(&ui, format!("已删除 {ok} 项"), false);
            } else if ok == 0 {
                set_toast(&ui, format!("删除失败：{}", errs[0]), true);
            } else {
                set_toast(&ui, format!("已删除 {ok} 项，{} 项失败：{}", errs.len(), errs[0]), true);
            }
            drop(ui);
            refresh_after_op(&w3);
        });
    });
}

fn ui_busy_cancelled() -> bool {
    CANCEL.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|f| f.load(Ordering::Relaxed)).unwrap_or(false)
}

// ────────────────────────── 压缩 ──────────────────────────

fn start_prepare_compress(w: &Weak<App>, _ui: &App, entries: Vec<Entry>, format: String, output: String) {
    let w2 = w.clone();
    let entries_c = entries.clone();
    let format_c = format.clone();
    let output_c = output.clone();
    spawn_named("files-compress-check", move || {
        let exists = backend().stat(&output_c).is_ok();
        let w3 = w2.clone();
        let _ = w2.upgrade_in_event_loop(move |ui| {
            if !ui.global::<FilesApp>().get_visible() {
                return;
            }
            if exists {
                {
                    let mut st = state();
                    st.pending_compress = Some((entries_c.clone(), format_c.clone(), output_c.clone()));
                    st.sheet = "confirm".into();
                    st.confirm_id = "compress-overwrite".into();
                }
                let g = ui.global::<FilesApp>();
                g.set_confirm_title("覆盖已有压缩包？".into());
                g.set_confirm_body(format!("{} 已存在，继续将覆盖写入新的压缩包。", output_c).into());
                g.set_confirm_label("覆盖压缩".into());
                g.set_confirm_danger(true);
                g.set_sheet("confirm".into());
            } else {
                start_compress(&w3, &ui, entries_c, format_c, output_c);
            }
        });
    });
}

fn start_compress(w: &Weak<App>, ui: &App, entries: Vec<Entry>, format: String, output: String) {
    let paths: Vec<String> = entries.iter().map(|e| e.path.clone()).collect();
    let _ = set_busy(
        ui,
        format!("正在压缩为 {} · {} 项…", format.to_uppercase(), entries.len()),
        false,
    );
    let w2 = w.clone();
    let output_c = output.clone();
    let format_c = format.clone();
    spawn_named("files-compress", move || {
        let res = backend().compress(&paths, &output_c, &format_c);
        let out_name = ops::base_name(&output_c);
        let w3 = w2.clone();
        let _ = w2.upgrade_in_event_loop(move |ui| {
            finish_busy(&ui);
            if !ui.global::<FilesApp>().get_visible() {
                return;
            }
            match res {
                Ok(()) => {
                    set_toast(&ui, format!("已生成压缩包 {out_name}"), false);
                    refresh_after_op(&w3);
                }
                Err(e) => set_toast(&ui, format!("压缩失败：{e}"), true),
            }
        });
    });
}

// ────────────────────────── 解压 ──────────────────────────

fn open_extract_sheet(ui: &App, entry: Entry) {
    let base_dir = {
        let st = state();
        if ui.global::<FilePreview>().get_visible()
            && st.preview.as_ref().map(|p| p.path == entry.path).unwrap_or(false)
        {
            ops::parent_path(&entry.path)
        } else {
            st.cwd.clone()
        }
    };
    let ex = ExtractState { archive: entry.clone(), base_dir, new_dir: true, overwrite: false };
    {
        let mut st = state();
        st.extract = Some(ex);
        st.sheet = "extract".into();
    }
    let dest = {
        let st = state();
        st.extract.as_ref().map(extract_dest).unwrap_or_default()
    };
    let g = ui.global::<FilesApp>();
    g.set_sheet_entry_name(entry.name.clone().into());
    g.set_sheet_entry_path(entry.path.clone().into());
    g.set_extract_new_dir(true);
    g.set_extract_overwrite(false);
    g.set_extract_dest(dest.clone().into());
    g.set_extract_note(format!("目标：{dest}").into());
    g.set_sheet("extract".into());
}

fn extract_dest(ex: &ExtractState) -> String {
    if ex.new_dir { ops::join_path(&ex.base_dir, &ops::archive_stem(&ex.archive.name)) } else { ex.base_dir.clone() }
}

fn sync_extract_ui(ui: &App, ex: &ExtractState) {
    let dest = extract_dest(ex);
    let g = ui.global::<FilesApp>();
    g.set_extract_new_dir(ex.new_dir);
    g.set_extract_overwrite(ex.overwrite);
    g.set_extract_dest(dest.clone().into());
    g.set_extract_note(format!("目标：{dest}").into());
}

fn start_extract(w: &Weak<App>, ui: &App) {
    let ex = { state().extract.take() };
    let Some(ex) = ex else { return };
    let dest = extract_dest(&ex);
    let new_dir = ex.new_dir;
    {
        let mut st = state();
        st.sheet.clear();
        st.action_ctx = None;
    }
    set_sheet(ui, "");
    let _ = set_busy(ui, "正在解压，请稍候…", false);
    let w2 = w.clone();
    spawn_named("files-extract", move || {
        let be = backend();
        let res: Result<(), String> = (|| {
            if new_dir {
                be.mkdir(&dest)?;
            }
            be.extract(&ex.archive.path, &dest, ex.overwrite)
        })();
        let w3 = w2.clone();
        let dest_c = dest.clone();
        let _ = w2.upgrade_in_event_loop(move |ui| {
            finish_busy(&ui);
            if !ui.global::<FilesApp>().get_visible() {
                return;
            }
            match res {
                Ok(()) => {
                    if ui.global::<FilePreview>().get_visible() {
                        close_preview(&ui);
                    }
                    if ui.global::<FilesApp>().get_search_visible() {
                        close_search(&ui);
                    }
                    set_toast(&ui, format!("已解压到 {dest_c}"), false);
                    if new_dir {
                        start_load(&w3, &ui, dest_c.clone(), None, true);
                    } else {
                        refresh_after_op(&w3);
                    }
                }
                Err(e) => {
                    set_toast(&ui, format!("解压失败：{e}"), true);
                    refresh_after_op(&w3);
                }
            }
        });
    });
}

// ────────────────────────── 目录大小统计 ──────────────────────────

fn run_dirsize(w: &Weak<App>, ui: &App, path: &str) {
    let root = { state().cwd.clone() };
    let path = path.to_string();
    let cancel = set_busy(ui, format!("正在统计文件夹大小：\n{path}"), true);
    let w2 = w.clone();
    spawn_named("files-dirsize", move || {
        let be = backend();
        let job = match be.dirsize_start(&root, &path) {
            Ok(j) => j,
            Err(e) => {
                let _ = w2.upgrade_in_event_loop(move |ui| {
                    finish_busy(&ui);
                    set_toast(&ui, format!("统计失败：{e}"), true);
                });
                return;
            }
        };
        let mut status = None;
        let mut cancelled = false;
        let mut last = Instant::now();
        loop {
            if cancel.load(Ordering::Relaxed) {
                let _ = be.dirsize_cancel(&job);
                cancelled = true;
                break;
            }
            match be.dirsize_status(&job) {
                Ok(st) => {
                    let running = st.state == "running";
                    if last.elapsed() >= Duration::from_millis(450) {
                        last = Instant::now();
                        let text = format!(
                            "正在统计：{}\n已扫描 {} 项 · {}\n{}",
                            path,
                            st.files,
                            ops::format_size(st.bytes),
                            st.current.as_deref().unwrap_or("")
                        );
                        let w3 = w2.clone();
                        let _ = w3.upgrade_in_event_loop(move |ui| {
                            if ui.global::<FilesApp>().get_busy() {
                                set_busy_text(&ui, text);
                            }
                        });
                    }
                    if !running {
                        status = Some(st);
                        break;
                    }
                }
                Err(e) => {
                    let _ = w2.upgrade_in_event_loop(move |ui| {
                        finish_busy(&ui);
                        set_toast(&ui, format!("统计失败：{e}"), true);
                    });
                    return;
                }
            }
            std::thread::sleep(Duration::from_millis(350));
        }
        let w3 = w2.clone();
        let path_c = path.clone();
        let _ = w2.upgrade_in_event_loop(move |ui| {
            finish_busy(&ui);
            if !ui.global::<FilesApp>().get_visible() {
                return;
            }
            let _ = &w3;
            if cancelled {
                set_toast(&ui, "已取消统计", false);
                return;
            }
            let Some(st) = status else {
                set_toast(&ui, "统计失败", true);
                return;
            };
            if st.state == "cancelled" {
                set_toast(&ui, "已取消统计", false);
                return;
            }
            if st.state != "done" || st.sizes.is_empty() {
                let msg = st.errors.first().cloned().unwrap_or_else(|| "没有扫描结果".into());
                set_toast(&ui, format!("统计失败：{msg}"), true);
                return;
            }
            let ds = &st.sizes[0];
            let rows = vec![
                FilePropRow { label: "名称".into(), value: ops::base_name(&path_c).into(), mono: false },
                FilePropRow { label: "完整路径".into(), value: path_c.clone().into(), mono: true },
                FilePropRow {
                    label: "占用大小".into(),
                    value: format!("{}（{} 字节）", ops::format_size(ds.size), ds.size).into(),
                    mono: false,
                },
                FilePropRow {
                    label: "文件数".into(), value: format!("{} 个文件", ds.files).into(), mono: true
                },
                FilePropRow {
                    label: "子目录数".into(),
                    value: format!("{} 个目录", ds.dirs).into(),
                    mono: true,
                },
                FilePropRow {
                    label: "读取错误".into(),
                    value: format!("{} 个条目", ds.errors).into(),
                    mono: true,
                },
            ];
            show_props_sheet(&ui, rows);
        });
    });
}

// ────────────────────────── 预览 ──────────────────────────

enum PreviewPayload {
    Error(String),
    Text {
        entry: Entry,
        lang: Lang,
        text: String,
        total_size: usize,
        loaded_size: usize,
        eof: bool,
        can_edit: bool,
        read_only_note: Option<String>,
    },
    Image {
        entry: Entry,
        bytes: Vec<u8>,
        dims: Option<(u32, u32)>,
        thumb_dims: (u32, u32),
        list: Vec<String>,
        index: usize,
    },
    Hex {
        entry: Entry,
        size: u64,
    },
    Info {
        entry: Entry,
        note: String,
    },
}

fn load_preview_payload(path: &str) -> PreviewPayload {
    let be = backend();
    let entry = match be.stat(path) {
        Ok(e) => e,
        Err(e) => return PreviewPayload::Error(format!("无法读取文件信息：{e}")),
    };
    if entry.is_dir {
        return PreviewPayload::Error("这是文件夹，无法预览".into());
    }
    let kind = ops::classify(&entry.name, entry.is_dir);
    match kind {
        ops::KIND_IMAGE => {
            let bytes = match be.thumb(path, 1024) {
                Ok(b) => b,
                Err(e) => return PreviewPayload::Error(format!("无法加载图片：{e}")),
            };
            let thumb_dims = hl::image_dimensions(&bytes).unwrap_or((1, 1));
            let dims =
                be.download_range(path, 0, 65535).ok().and_then(|b| hl::image_dimensions(&b)).or(Some(thumb_dims));
            let parent = ops::parent_path(&entry.path);
            let list: Vec<String> = be
                .list(&parent)
                .map(|l| {
                    let mut es = ops::order_entries(l.entries, "name", false, false);
                    es.retain(|e| !e.is_dir && ops::classify(&e.name, false) == ops::KIND_IMAGE);
                    es.into_iter().map(|e| e.path).collect()
                })
                .unwrap_or_default();
            let index = list.iter().position(|p| p == &entry.path).unwrap_or(0);
            PreviewPayload::Image { entry, bytes, dims, thumb_dims, list, index }
        }
        ops::KIND_ARCHIVE => PreviewPayload::Info {
            note: if ops::extractable_archive(&entry.name) {
                "可从「⋯」菜单或列表菜单选择解压（支持 zip / 7z / rar）。".into()
            } else {
                "该归档格式暂不支持在面板内解压，可查看属性或十六进制内容。".into()
            },
            entry,
        },
        ops::KIND_PDF => PreviewPayload::Info {
            note: "面板不内置 PDF 渲染器；可用十六进制查看原始内容，或复制到其他设备阅读。".into(),
            entry,
        },
        ops::KIND_AUDIO | ops::KIND_VIDEO => PreviewPayload::Info {
            note: "面板不内置音视频播放器；可用十六进制查看内容或复制到其他设备播放。".into(),
            entry,
        },
        ops::KIND_BINARY => PreviewPayload::Hex { size: entry.size, entry },
        _ => match be.read(path, 0, TEXT_CHUNK) {
            Ok(r) => {
                if r.is_binary {
                    return PreviewPayload::Hex { entry, size: r.total_size as u64 };
                }
                let lang = hl::detect_lang(&entry.name);
                let mut text = r.content.clone().unwrap_or_default();
                let mut read_only_note = None;
                let mut eof = !r.truncated;
                let mut loaded_size = r.read_size;
                let total = r.total_size;
                if r.encoding == "utf-8-lossy" {
                    eof = true;
                    let mut fallback = None;
                    if total > 0 {
                        let end = (TEXT_CHUNK.min(total) - 1) as u64;
                        if let Ok(raw) = be.download_range(path, 0, end) {
                            fallback = hl::decode_fallback(&raw);
                        }
                    }
                    if let Some((s, label)) = fallback {
                        text = s;
                        read_only_note = Some(format!("{label} 只读预览"));
                    } else {
                        read_only_note = Some("非 UTF-8 字节 · 只读预览".into());
                    }
                    loaded_size = total;
                } else if r.encoding != "utf-8" {
                    eof = true;
                    loaded_size = total;
                    read_only_note = Some(format!("编码 {} · 只读预览", r.encoding));
                }
                if eof && read_only_note.is_none() {
                    loaded_size = total;
                }
                let can_edit = read_only_note.is_none() && r.encoding == "utf-8" && total <= EDIT_LIMIT && !r.is_binary;
                PreviewPayload::Text {
                    entry,
                    lang,
                    text,
                    total_size: total,
                    loaded_size,
                    eof,
                    can_edit,
                    read_only_note,
                }
            }
            Err(e) => PreviewPayload::Error(format!("读取失败：{e}")),
        },
    }
}

fn open_preview(w: &Weak<App>, ui: &App, path: &str) {
    let gen_id = {
        let mut st = state();
        st.preview_gen += 1;
        st.hex_gen += 1;
        st.edit = None;
        st.preview = None;
        st.sheet.clear();
        st.action_ctx = None;
        st.confirm_id.clear();
        st.input = None;
        st.preview_gen
    };
    let name = ops::base_name(path);
    {
        let fp = ui.global::<FilePreview>();
        fp.set_visible(true);
        fp.set_edit_visible(false);
        fp.set_edit_kb(true);
        fp.set_loading(true);
        fp.set_error("".into());
        fp.set_name(name.clone().into());
        fp.set_path(path.into());
        fp.set_subtitle("".into());
        fp.set_kind("info".into());
        fp.set_find_active(false);
        fp.set_find_query("".into());
        fp.set_find_info("".into());
        fp.set_can_edit(false);
        fp.set_can_load_more(false);
        fp.set_scroll_info("".into());
        fp.set_text_note("".into());
        fp.set_image_total(0);
        fp.set_image_index(0);
        fp.set_hex_pages(1);
        fp.set_hex_page(0);
        fp.set_hex_info("".into());
        fp.set_info_note("".into());
        fp.set_runs(ModelRc::new(VecModel::<FileRun>::from(Vec::new())));
        fp.set_hex_rows(ModelRc::new(VecModel::<FileHexRow>::from(Vec::new())));
        fp.set_info(ModelRc::new(VecModel::<FilePropRow>::from(Vec::new())));
    }
    ui.global::<FilesApp>().set_sheet("".into());
    ui.global::<FilesApp>().set_input_visible(false);
    crate::keyboard::cancel(ui);
    let w2 = w.clone();
    let path_owned = path.to_string();
    spawn_named("files-preview", move || {
        let payload = load_preview_payload(&path_owned);
        let w3 = w2.clone();
        let _ = w2.upgrade_in_event_loop(move |ui| {
            if state().preview_gen != gen_id || !ui.global::<FilePreview>().get_visible() {
                return;
            }
            apply_preview_payload(&w3, &ui, payload);
        });
    });
}

fn apply_preview_payload(w: &Weak<App>, ui: &App, payload: PreviewPayload) {
    let fp = ui.global::<FilePreview>();
    fp.set_loading(false);
    match payload {
        PreviewPayload::Error(e) => {
            fp.set_error(e.into());
            fp.set_subtitle("ERROR · 无法预览".into());
            fp.set_kind("info".into());
        }
        PreviewPayload::Text { entry, lang, text, total_size, loaded_size, eof, can_edit, read_only_note } => {
            let mut p = PreviewState::blank(&entry.path, &entry.name, entry.clone());
            p.kind = "text".into();
            p.lang = lang;
            p.text = text;
            p.total_size = total_size;
            p.loaded_size = loaded_size;
            p.eof = eof;
            p.can_edit = can_edit;
            p.read_only_note = read_only_note;
            p.cols = fp.get_cols().max(24) as usize;
            let auto_edit = {
                let mut st = state();
                let auto = st.auto_edit && can_edit;
                st.auto_edit = false;
                st.preview = Some(p);
                auto
            };
            fp.set_kind("text".into());
            fp.set_syntax_name(hl::lang_label(lang).into());
            fp.set_is_markdown(lang.is_markdown());
            fp.set_markdown_view(false);
            fp.set_highlight(true);
            fp.set_can_edit(can_edit);
            fp.set_find_active(false);
            fp.set_find_query("".into());
            fp.set_find_info("".into());
            fp.set_subtitle(
                format!("TEXT · {} · {}", hl::lang_label(lang), ops::format_size(total_size as u64)).into(),
            );
            {
                let mut st = state();
                rebuild_text_full(ui, &mut st, true);
            }
            if auto_edit {
                start_edit_open(w, ui);
            }
        }
        PreviewPayload::Image { entry, bytes, dims, thumb_dims, list, index } => {
            let fmt = hl::sniff_image_format(&bytes).or(Some("jpeg"));
            let image = match Image::load_from_data(&bytes, fmt) {
                Ok(i) => i,
                Err(e) => {
                    fp.set_error(format!("无法解码图片：{e}").into());
                    fp.set_subtitle("ERROR · 无法预览".into());
                    fp.set_kind("info".into());
                    return;
                }
            };
            let mut p = PreviewState::blank(&entry.path, &entry.name, entry.clone());
            p.kind = "image".into();
            p.image_list = list.clone();
            p.image_index = index;
            p.zoom = 1.0;
            p.orig_dims = dims;
            p.thumb_dims = thumb_dims;
            let (ow, oh) = dims.unwrap_or(thumb_dims);
            fp.set_kind("image".into());
            fp.set_image(image);
            fp.set_zoom(1.0);
            fp.set_image_index(index as i32);
            fp.set_image_total(list.len() as i32);
            fp.set_subtitle(format!("IMAGE · {}×{} · {}", ow, oh, ops::format_size(entry.size)).into());
            fp.set_can_edit(false);
            fp.set_can_load_more(false);
            {
                let mut st = state();
                st.preview = Some(p.clone());
                if let Some(p) = st.preview.as_mut() {
                    apply_image_zoom(ui, p);
                }
            }
        }
        PreviewPayload::Hex { entry, size } => {
            let mut p = PreviewState::blank(&entry.path, &entry.name, entry.clone());
            p.kind = "hex".into();
            p.total_size = size as usize;
            p.hex_pages = size.div_ceil(HEX_PAGE_SIZE).max(1) as usize;
            p.hex_page = 0;
            let total = p.total_size;
            let pages = p.hex_pages;
            {
                let mut st = state();
                st.preview = Some(p);
                let _ = total;
            }
            fp.set_kind("hex".into());
            fp.set_subtitle(format!("HEX · {}", ops::format_size(size)).into());
            fp.set_can_edit(false);
            fp.set_can_load_more(false);
            fp.set_hex_page(0);
            fp.set_hex_pages(pages as i32);
            fp.set_hex_rows(ModelRc::new(VecModel::<FileHexRow>::from(Vec::new())));
            load_hex_page(w, ui, 0, false);
        }
        PreviewPayload::Info { entry, note } => {
            let mut p = PreviewState::blank(&entry.path, &entry.name, entry.clone());
            p.kind = "info".into();
            let kind = ops::classify(&entry.name, false);
            let rows = build_props(&entry);
            fp.set_kind("info".into());
            fp.set_info(ModelRc::new(VecModel::from(rows)));
            fp.set_info_note(note.into());
            fp.set_subtitle(format!("FILE · {}", kind_label(kind)).into());
            fp.set_can_edit(false);
            fp.set_can_load_more(false);
            {
                let mut st = state();
                st.preview = Some(p);
            }
        }
    }
}

fn gutter_width(total_lines: usize) -> usize {
    total_lines.max(1).to_string().len().max(3)
}

fn text_note(p: &PreviewState) -> String {
    let mut s = format!("{} 行 · {}", p.lines.len(), ops::format_size(p.total_size as u64));
    if let Some(note) = &p.read_only_note {
        s.push_str(" · ");
        s.push_str(note);
    } else if p.total_size > EDIT_LIMIT {
        s.push_str(" · 超过 1 MB 只读");
    } else if !p.eof {
        s.push_str(&format!(" · 已加载 {}", ops::format_size(p.loaded_size as u64)));
    } else {
        s.push_str(" · UTF-8");
    }
    s
}

fn rebuild_text_full(ui: &App, st: &mut State, reset_top: bool) {
    let Some(p) = st.preview.as_mut() else { return };
    if p.kind != "text" {
        return;
    }
    if !p.highlight {
        p.lines = p
            .text
            .split('\n')
            .map(|l| {
                l.strip_suffix('\r')
                    .unwrap_or(l)
                    .chars()
                    .filter(|c| !c.is_control() || *c == '\t')
                    .map(|c| (c, Style::Plain))
                    .collect()
            })
            .collect();
    } else if p.lang.is_markdown() && p.markdown_view {
        p.lines = hl::render_markdown(&p.text);
    } else {
        p.lines = hl::highlight_source(&p.text, p.lang);
    }
    if reset_top {
        p.top = 0;
    }
    rewrap_text(ui, p, false);
}

fn rewrap_text(ui: &App, p: &mut PreviewState, reset_top: bool) {
    if p.kind != "text" {
        return;
    }
    let gutter = gutter_width(p.lines.len());
    let content_cols = p.cols.saturating_sub(gutter + 1).max(16);
    p.visual = hl::wrap_lines(&p.lines, content_cols);
    if reset_top {
        p.top = 0;
    }
    p.matches = if p.find_query.is_empty() { Vec::new() } else { hl::find_matches(&p.visual, &p.find_query) };
    if p.find_cur >= p.matches.len() {
        p.find_cur = 0;
    }
    let max_top = p.visual.len().saturating_sub(1);
    if p.top > max_top {
        p.top = max_top;
    }
    let fp = ui.global::<FilePreview>();
    fp.set_can_load_more(!p.eof && p.read_only_note.is_none() && p.total_size > p.loaded_size);
    fp.set_text_note(text_note(p).into());
    fp.set_is_markdown(p.lang.is_markdown());
    fp.set_markdown_view(p.markdown_view);
    fp.set_highlight(p.highlight);
    fp.set_can_edit(p.can_edit && p.read_only_note.is_none());
    fp.set_subtitle(format!("TEXT · {} · {}", hl::lang_label(p.lang), ops::format_size(p.total_size as u64)).into());
    fp.set_find_active(!p.find_query.is_empty());
    fp.set_find_query(p.find_query.clone().into());
    render_text_window(ui, p);
}

fn style_color(style: Style, dark: bool) -> Color {
    let hex: u32 = match (style, dark) {
        (Style::Plain, true) => 0xC5CACF,
        (Style::Plain, false) => 0x3B4145,
        (Style::Keyword, true) => 0xA78BFA,
        (Style::Keyword, false) => 0x6346C0,
        (Style::Str, true) => 0x45D08A,
        (Style::Str, false) => 0x127E4A,
        (Style::Comment, true) => 0x6E7781,
        (Style::Comment, false) => 0x7A8288,
        (Style::Number, true) => 0xF5B440,
        (Style::Number, false) => 0x9A5E00,
        (Style::Func, true) => 0x4FB8E8,
        (Style::Func, false) => 0x0A7FA6,
        (Style::Type, true) => 0x45C8D4,
        (Style::Type, false) => 0x0D7280,
        (Style::Op, true) => 0x9AA3AC,
        (Style::Op, false) => 0x555C62,
        (Style::Heading | Style::Bold, true) => 0xF4F1EA,
        (Style::Heading | Style::Bold, false) => 0x111416,
        (Style::Emph, true) => 0xE6E1D8,
        (Style::Emph, false) => 0x2A2F33,
        (Style::Code, true) => 0xA78BFA,
        (Style::Code, false) => 0x6346C0,
        (Style::Quote, true) => 0x828A91,
        (Style::Quote, false) => 0x646B70,
        (Style::Link, true) => 0x4FB8E8,
        (Style::Link, false) => 0x0A7FA6,
        (Style::Tag, true) => 0x4FB8E8,
        (Style::Tag, false) => 0x0A7FA6,
        (Style::Attr, true) => 0xF5B440,
        (Style::Attr, false) => 0x9A5E00,
        (Style::Dim, true) => 0x626B74,
        (Style::Dim, false) => 0x7A8288,
    };
    Color::from_rgb_u8(((hex >> 16) & 0xFF) as u8, ((hex >> 8) & 0xFF) as u8, (hex & 0xFF) as u8)
}

fn render_text_window(ui: &App, p: &PreviewState) {
    let fp = ui.global::<FilePreview>();
    let dark = ui.global::<Theme>().get_dark();
    let cur = if p.matches.is_empty() { None } else { Some(p.find_cur) };
    let runs = hl::render_window(&p.visual, p.top, PREVIEW_VISIBLE_ROWS, p.lines.len(), &p.matches, cur);
    let rows: Vec<FileRun> = runs
        .into_iter()
        .map(|r| FileRun {
            row: r.row,
            col: r.col,
            width: r.width,
            text: r.text.into(),
            fg: style_color(r.style, dark),
            bg: Color::from_argb_u8(0, 0, 0, 0),
            bold: r.bold,
            highlight: r.highlight as i32,
        })
        .collect();
    fp.set_runs(ModelRc::new(VecModel::from(rows)));
    let total = p.lines.len();
    let cur_line = p.visual.get(p.top).map(|r| r.line_no).unwrap_or(1);
    let max_top = p.visual.len().saturating_sub(PREVIEW_VISIBLE_ROWS);
    let pct = p.top.checked_mul(100).and_then(|v| v.checked_div(max_top)).map(|v| v.min(100)).unwrap_or(100);
    fp.set_scroll_info(format!("行 {cur_line} / {total} · {pct}%").into());
    let info = if p.matches.is_empty() {
        if p.find_query.is_empty() { String::new() } else { "0 / 0".into() }
    } else {
        format!("{} / {}", p.find_cur + 1, p.matches.len())
    };
    fp.set_find_info(info.into());
}

fn find_step(ui: &App, dir: i32) {
    let mut st = state();
    let Some(p) = st.preview.as_mut() else { return };
    if p.kind != "text" || p.matches.is_empty() {
        return;
    }
    let n = p.matches.len() as i32;
    p.find_cur = ((p.find_cur as i32 + dir).rem_euclid(n)) as usize;
    let row = p.matches[p.find_cur].0;
    p.top = row.saturating_sub(PREVIEW_VISIBLE_ROWS / 3);
    render_text_window(ui, p);
}

fn close_preview(ui: &App) {
    let mut st = state();
    st.preview = None;
    st.edit = None;
    st.preview_gen += 1;
    st.hex_gen += 1;
    st.sheet.clear();
    st.action_ctx = None;
    st.confirm_id.clear();
    st.auto_edit = false;
    drop(st);
    let fp = ui.global::<FilePreview>();
    fp.set_visible(false);
    fp.set_edit_visible(false);
    fp.set_loading(false);
    fp.set_error("".into());
    fp.set_runs(ModelRc::new(VecModel::<FileRun>::from(Vec::new())));
    ui.global::<FilesApp>().set_sheet("".into());
    crate::keyboard::cancel(ui);
}

fn load_more_text(w: &Weak<App>, ui: &App) {
    let (path, offset, gen_id) = {
        let st = state();
        let Some(p) = st.preview.as_ref() else { return };
        if p.kind != "text" || p.eof || p.read_only_note.is_some() || p.total_size <= p.loaded_size {
            return;
        }
        if st.edit.is_some() {
            return;
        }
        (p.path.clone(), p.loaded_size, st.preview_gen)
    };
    let _ = ui;
    let w2 = w.clone();
    spawn_named("files-more", move || {
        let res = backend().read(&path, offset, TEXT_CHUNK);
        let _ = w2.upgrade_in_event_loop(move |ui| {
            if state().preview_gen != gen_id || !ui.global::<FilePreview>().get_visible() {
                return;
            }
            match res {
                Ok(r) => {
                    if r.is_binary {
                        return;
                    }
                    let mut st = state();
                    let Some(p) = st.preview.as_mut() else { return };
                    if p.kind != "text" {
                        return;
                    }
                    if let Some(c) = r.content {
                        p.text.push_str(&c);
                    }
                    p.total_size = r.total_size;
                    p.loaded_size = r.offset + r.read_size;
                    p.eof = !r.truncated || r.read_size == 0;
                    if p.eof {
                        p.loaded_size = p.total_size;
                    }
                    p.matches =
                        if p.find_query.is_empty() { Vec::new() } else { hl::find_matches(&p.visual, &p.find_query) };
                    rebuild_text_full(&ui, &mut st, false);
                }
                Err(e) => set_toast(&ui, format!("加载失败：{e}"), true),
            }
        });
    });
}

fn preview_action(w: &Weak<App>, ui: &App, id: &str) {
    match id {
        "reload" => {
            let path = state().preview.as_ref().map(|p| p.path.clone()).or_else(|| {
                let p = ui.global::<FilePreview>().get_path().to_string();
                if p.is_empty() { None } else { Some(p) }
            });
            if let Some(path) = path {
                open_preview(w, ui, &path);
            }
        }
        "menu" => {
            let entry = state().preview.as_ref().map(|p| (p.entry.clone(), p.kind.clone()));
            if let Some((entry, kind)) = entry {
                open_preview_menu(ui, &entry, &kind);
            }
        }
        "edit" => start_edit_open(w, ui),
        "find" => {
            let has_text = state().preview.as_ref().map(|p| p.kind == "text").unwrap_or(false);
            if has_text {
                open_input(ui, InputMode::Find);
            }
        }
        "highlight" => {
            let mut st = state();
            let Some(p) = st.preview.as_mut() else { return };
            if p.kind != "text" {
                return;
            }
            p.highlight = !p.highlight;
            if !p.highlight {
                p.markdown_view = false;
            }
            rebuild_text_full(ui, &mut st, false);
        }
        "markdown" => {
            let mut st = state();
            let Some(p) = st.preview.as_mut() else { return };
            if p.kind != "text" || !p.lang.is_markdown() || !p.highlight {
                return;
            }
            p.markdown_view = !p.markdown_view;
            rebuild_text_full(ui, &mut st, true);
        }
        "load-more" => load_more_text(w, ui),
        "edit-back" => {
            let dirty = state().edit.as_ref().map(|e| e.dirty).unwrap_or(false);
            let busy = ui.global::<FilePreview>().get_edit_busy();
            if busy {
                return;
            }
            if dirty {
                {
                    let mut st = state();
                    st.sheet = "confirm".into();
                    st.confirm_id = "edit-unsaved".into();
                }
                let g = ui.global::<FilesApp>();
                g.set_confirm_title("放弃修改？".into());
                g.set_confirm_body("当前文本有未保存的修改。\n\n放弃后编辑内容将丢失，无法恢复。".into());
                g.set_confirm_label("放弃修改并返回".into());
                g.set_confirm_danger(true);
                g.set_sheet("confirm".into());
            } else {
                finish_edit_close(w, ui);
            }
        }
        "edit-save" => save_editor(w, ui, false),
        "edit-kb" => edit_toggle_kb(ui),
        _ => {}
    }
}

fn edit_toggle_kb(ui: &App) {
    let fp = ui.global::<FilePreview>();
    let next = !fp.get_edit_kb();
    fp.set_edit_kb(next);
    if next {
        fp.set_edit_focus_seq(fp.get_edit_focus_seq() + 1);
        crate::keyboard::reset(ui, crate::keyboard::Variant::Input);
    } else {
        crate::keyboard::cancel(ui);
    }
}

fn preview_force_hex(w: &Weak<App>, ui: &App, entry: &Entry) {
    let size = entry.size;
    let pages = size.div_ceil(HEX_PAGE_SIZE).max(1) as usize;
    {
        let mut st = state();
        st.edit = None;
        st.hex_gen += 1;
        let reuse = st.preview.as_ref().map(|p| p.path == entry.path).unwrap_or(false);
        if reuse && let Some(p) = st.preview.as_mut() {
            p.kind = "hex".into();
            p.entry = entry.clone();
            p.total_size = size as usize;
            p.hex_pages = pages;
            p.hex_page = 0;
            p.find_query.clear();
            p.matches.clear();
            p.find_cur = 0;
        } else {
            let mut p = PreviewState::blank(&entry.path, &entry.name, entry.clone());
            p.kind = "hex".into();
            p.total_size = size as usize;
            p.hex_pages = pages;
            st.preview = Some(p);
        }
        if st.sheet == "actions" {
            st.sheet.clear();
            st.action_ctx = None;
        }
    }
    set_sheet(ui, "");
    let fp = ui.global::<FilePreview>();
    fp.set_visible(true);
    fp.set_edit_visible(false);
    fp.set_edit_kb(true);
    fp.set_kind("hex".into());
    fp.set_name(entry.name.clone().into());
    fp.set_path(entry.path.clone().into());
    fp.set_subtitle(format!("HEX · {}", ops::format_size(size)).into());
    fp.set_loading(false);
    fp.set_error("".into());
    fp.set_can_edit(false);
    fp.set_can_load_more(false);
    fp.set_find_active(false);
    fp.set_find_query("".into());
    fp.set_find_info("".into());
    fp.set_hex_page(0);
    fp.set_hex_pages(pages as i32);
    fp.set_hex_rows(ModelRc::new(VecModel::<FileHexRow>::from(Vec::new())));
    load_hex_page(w, ui, 0, false);
}

fn load_hex_page(w: &Weak<App>, ui: &App, page: usize, show_loading: bool) {
    let (path, size, gen_id, pages) = {
        let mut st = state();
        let Some(p) = st.preview.as_ref() else { return };
        if p.kind != "hex" {
            return;
        }
        let path = p.path.clone();
        let size = p.entry.size;
        let pages = size.div_ceil(HEX_PAGE_SIZE).max(1) as usize;
        let page = page.min(pages - 1);
        st.hex_gen += 1;
        let gen_id = st.hex_gen;
        if let Some(p) = st.preview.as_mut() {
            p.hex_page = page;
            p.hex_pages = pages;
        }
        (path, size, gen_id, pages)
    };
    let page = page.min(pages - 1);
    let fp = ui.global::<FilePreview>();
    fp.set_hex_page(page as i32);
    fp.set_hex_pages(pages as i32);
    if size == 0 {
        fp.set_hex_rows(ModelRc::new(VecModel::<FileHexRow>::from(Vec::new())));
        fp.set_hex_info("空文件 · 0 字节".into());
        if show_loading {
            fp.set_loading(false);
        }
        return;
    }
    let start = page as u64 * HEX_PAGE_SIZE;
    let end = (start + HEX_PAGE_SIZE - 1).min(size - 1);
    if show_loading {
        fp.set_loading(true);
    } else {
        fp.set_hex_info(format!("正在读取第 {}/{} 页…", page + 1, pages).into());
    }
    let w2 = w.clone();
    spawn_named("files-hex", move || {
        let res = backend().download_range(&path, start, end);
        let _ = w2.upgrade_in_event_loop(move |ui| {
            if state().hex_gen != gen_id || !ui.global::<FilePreview>().get_visible() {
                return;
            }
            match res {
                Ok(data) => {
                    let hex = hl::hex_page(&data, start);
                    let rows: Vec<FileHexRow> = hex
                        .rows
                        .into_iter()
                        .map(|(o, h, a)| FileHexRow { offset: o.into(), hex: h.into(), ascii: a.into() })
                        .collect();
                    let end_addr = if data.is_empty() { start } else { start + data.len() as u64 - 1 };
                    let fp = ui.global::<FilePreview>();
                    fp.set_hex_rows(ModelRc::new(VecModel::from(rows)));
                    fp.set_hex_info(
                        format!(
                            "0x{start:08X}–0x{end_addr:08X} · 第 {}/{} 页 · 共 {}",
                            page + 1,
                            pages,
                            ops::format_size(size)
                        )
                        .into(),
                    );
                    fp.set_hex_page(page as i32);
                    fp.set_hex_pages(pages as i32);
                    if show_loading {
                        fp.set_loading(false);
                    }
                }
                Err(e) => {
                    if show_loading {
                        let fp = ui.global::<FilePreview>();
                        fp.set_loading(false);
                        fp.set_error(format!("读取失败：{e}").into());
                    } else {
                        set_toast(&ui, format!("读取失败：{e}"), true);
                    }
                }
            }
        });
    });
}

fn hex_go(w: &Weak<App>, page: usize) {
    let Some(ui) = w.upgrade() else { return };
    let pages = state().preview.as_ref().map(|p| p.hex_pages).unwrap_or(1);
    let page = page.min(pages.saturating_sub(1));
    load_hex_page(w, &ui, page, false);
}

fn apply_image_zoom(ui: &App, p: &mut PreviewState) {
    let (tw, th) = p.thumb_dims;
    let tw = tw.max(1) as f32;
    let th = th.max(1) as f32;
    let fit = (IMAGE_VIEW_W / tw).min(IMAGE_VIEW_H / th).max(0.01);
    let w = (tw * fit * p.zoom).round().max(1.0);
    let h = (th * fit * p.zoom).round().max(1.0);
    let (ow, oh) = p.orig_dims.unwrap_or(p.thumb_dims);
    let fp = ui.global::<FilePreview>();
    fp.set_zoom(p.zoom);
    fp.set_image_w(w);
    fp.set_image_h(h);
    fp.set_image_info(
        format!(
            "{}×{} · {} · {}%",
            ow,
            oh,
            ops::format_size(p.entry.size),
            (p.zoom * 100.0).round() as i32
        )
        .into(),
    );
}

fn zoom_step(ui: &App, dir: i32) {
    const STEPS: [f32; 8] = [1.0, 1.25, 1.5, 2.0, 3.0, 4.0, 5.0, 6.0];
    let mut st = state();
    let Some(p) = st.preview.as_mut() else { return };
    if p.kind != "image" {
        return;
    }
    let cur = p.zoom;
    let next = if dir > 0 {
        STEPS.iter().copied().find(|s| *s > cur + 0.01).unwrap_or(6.0)
    } else {
        STEPS.iter().rev().copied().find(|s| *s < cur - 0.01).unwrap_or(1.0)
    };
    p.zoom = next.clamp(0.5, 6.0);
    apply_image_zoom(ui, p);
}

fn image_step(w: &Weak<App>, ui: &App, dir: i32) {
    let next = {
        let st = state();
        let Some(p) = st.preview.as_ref() else { return };
        if p.image_list.len() < 2 {
            return;
        }
        let n = p.image_list.len() as i32;
        let idx = ((p.image_index as i32 + dir).rem_euclid(n)) as usize;
        p.image_list.get(idx).cloned()
    };
    if let Some(path) = next {
        open_preview(w, ui, &path);
    }
}

// ────────────────────────── 编辑器 ──────────────────────────

fn start_edit_open(w: &Weak<App>, ui: &App) {
    let (path, name, gen_id) = {
        let st = state();
        let Some(p) = st.preview.as_ref() else { return };
        if p.kind != "text" {
            return;
        }
        if !p.can_edit || p.read_only_note.is_some() {
            drop(st);
            set_toast(ui, "此文件只读，无法编辑（非 UTF-8 或超过 1 MB）", true);
            return;
        }
        (p.path.clone(), p.name.clone(), st.preview_gen)
    };
    let w2 = w.clone();
    spawn_named("files-edit-open", move || {
        let be = backend();
        let res: Result<(String, u64), String> = (|| {
            let r = be.read(&path, 0, EDIT_LIMIT)?;
            if r.is_binary {
                return Err("二进制文件不能编辑".into());
            }
            if r.encoding != "utf-8" {
                return Err("非 UTF-8 文本仅支持预览".into());
            }
            if r.truncated {
                return Err("文件超过 1 MB，仅支持预览".into());
            }
            Ok((r.content.unwrap_or_default(), r.total_size as u64))
        })();
        let path_c = path.clone();
        let name_c = name.clone();
        let _ = w2.upgrade_in_event_loop(move |ui| {
            if state().preview_gen != gen_id || !ui.global::<FilePreview>().get_visible() {
                return;
            }
            match res {
                Err(e) => set_toast(&ui, format!("无法编辑：{e}"), true),
                Ok((text, size)) => {
                    {
                        let mut st = state();
                        if st.preview_gen != gen_id {
                            return;
                        }
                        st.edit = Some(EditState {
                            path: path_c,
                            opened_size: size,
                            saved_text: text.clone(),
                            current: text.clone(),
                            dirty: false,
                            saved_any: false,
                        });
                    }
                    let lines = text.matches('\n').count() + 1;
                    let chars = text.chars().count();
                    let fp = ui.global::<FilePreview>();
                    fp.set_edit_title(name_c.into());
                    fp.set_edit_text(text.into());
                    fp.set_edit_note(format!("{chars} 字符 · {lines} 行 · UTF-8 · 未修改").into());
                    fp.set_edit_dirty(false);
                    fp.set_edit_busy(false);
                    fp.set_edit_error("".into());
                    fp.set_edit_kb(true);
                    fp.set_edit_visible(true);
                    fp.set_edit_focus_seq(fp.get_edit_focus_seq() + 1);
                    crate::keyboard::reset(&ui, crate::keyboard::Variant::Input);
                }
            }
        });
    });
}

fn finish_edit_close(w: &Weak<App>, ui: &App) {
    let (path, saved) = {
        let mut st = state();
        let info = st.edit.take().map(|e| (e.path, e.saved_any));
        st.sheet.clear();
        st.confirm_id.clear();
        info.unwrap_or_default()
    };
    let fp = ui.global::<FilePreview>();
    fp.set_edit_visible(false);
    fp.set_edit_busy(false);
    fp.set_edit_error("".into());
    fp.set_edit_dirty(false);
    ui.global::<FilesApp>().set_sheet("".into());
    crate::keyboard::cancel(ui);
    if saved && !path.is_empty() && fp.get_visible() {
        open_preview(w, ui, &path);
    }
}

fn conflict_like(msg: &str) -> bool {
    let m = msg.to_lowercase();
    m.contains("changed") || m.contains("reload") || m.contains("expected")
}

fn save_editor(w: &Weak<App>, ui: &App, force: bool) {
    let (path, content, baseline) = {
        let mut st = state();
        let Some(edit) = st.edit.as_mut() else { return };
        if ui.global::<FilePreview>().get_edit_busy() {
            return;
        }
        let path = edit.path.clone();
        let content = edit.current.clone();
        let baseline = edit.opened_size;
        (path, content, baseline)
    };
    let fp = ui.global::<FilePreview>();
    fp.set_edit_busy(true);
    fp.set_edit_error("".into());
    let w2 = w.clone();
    spawn_named("files-save", move || {
        let expected = if force { None } else { Some(baseline) };
        let res = backend().write(&path, &content, false, expected);
        let content_c = content.clone();
        let path_c = path.clone();
        let _ = w2.upgrade_in_event_loop(move |ui| {
            if !ui.global::<FilePreview>().get_visible() {
                return;
            }
            let fp = ui.global::<FilePreview>();
            match res {
                Ok(()) => {
                    fp.set_edit_busy(false);
                    let mut st = state();
                    let same = st.edit.as_ref().map(|e| e.path == path_c).unwrap_or(false);
                    if same && let Some(edit) = st.edit.as_mut() {
                        edit.saved_text = content_c.clone();
                        edit.opened_size = content_c.len() as u64;
                        edit.dirty = edit.current != edit.saved_text;
                        if !edit.dirty {
                            edit.saved_any = true;
                        }
                    }
                    let dirty = st.edit.as_ref().map(|e| e.dirty).unwrap_or(false);
                    drop(st);
                    fp.set_edit_dirty(dirty);
                    fp.set_edit_error("".into());
                    let chars = content_c.chars().count();
                    let lines = content_c.matches('\n').count() + 1;
                    fp.set_edit_note(
                        format!("{chars} 字符 · {lines} 行 · UTF-8 · 已保存 {}", ops::format_time(ops::now_secs())).into(),
                    );
                    crate::haptic::tap();
                }
                Err(e) => {
                    fp.set_edit_busy(false);
                    if !force && conflict_like(&e) {
                        {
                            let mut st = state();
                            st.sheet = "confirm".into();
                            st.confirm_id = "edit-conflict".into();
                        }
                        let g = ui.global::<FilesApp>();
                        g.set_confirm_title("文件已在外部被修改".into());
                        g.set_confirm_body(
                            "磁盘上的文件与打开编辑时的基线不一致（可能被终端或其他程序改动）。\n\n点「覆盖保存」用当前编辑内容覆盖；点「取消」将重新加载磁盘版本并放弃当前修改。"
                                .into(),
                        );
                        g.set_confirm_label("覆盖保存".into());
                        g.set_confirm_danger(true);
                        g.set_sheet("confirm".into());
                    } else {
                        fp.set_edit_error(format!("保存失败：{e}").into());
                    }
                }
            }
        });
    });
}

fn force_save_editor(w: &Weak<App>, ui: &App) {
    save_editor(w, ui, true);
}

fn reload_editor_from_disk(w: &Weak<App>, _ui: &App) {
    let (path, gen_id) = {
        let st = state();
        let Some(edit) = st.edit.as_ref() else { return };
        (edit.path.clone(), st.preview_gen)
    };
    let w2 = w.clone();
    spawn_named("files-reload-edit", move || {
        let res = backend().read(&path, 0, EDIT_LIMIT);
        let _ = w2.upgrade_in_event_loop(move |ui| {
            if state().preview_gen != gen_id || !ui.global::<FilePreview>().get_visible() {
                return;
            }
            match res {
                Ok(r) if !r.is_binary && r.encoding == "utf-8" && !r.truncated => {
                    let text = r.content.unwrap_or_default();
                    let size = r.total_size as u64;
                    {
                        let mut st = state();
                        if let Some(edit) = st.edit.as_mut() {
                            edit.saved_text = text.clone();
                            edit.current = text.clone();
                            edit.opened_size = size;
                            edit.dirty = false;
                        }
                    }
                    let fp = ui.global::<FilePreview>();
                    fp.set_edit_text(text.clone().into());
                    fp.set_edit_dirty(false);
                    fp.set_edit_error("".into());
                    fp.set_edit_busy(false);
                    fp.set_edit_focus_seq(fp.get_edit_focus_seq() + 1);
                    fp.set_edit_note(
                        format!(
                            "{} 字符 · {} 行 · UTF-8 · 已重新加载磁盘版本",
                            text.chars().count(),
                            text.matches('\n').count() + 1
                        )
                        .into(),
                    );
                }
                Ok(_) => {
                    ui.global::<FilePreview>().set_edit_error("重新加载失败：文件已变为二进制或超过限制".into());
                }
                Err(e) => {
                    ui.global::<FilePreview>().set_edit_error(format!("重新加载失败：{e}").into());
                }
            }
        });
    });
}

// ────────────────────────── 公共键盘（input 变体）按键 ──────────────────────────

fn dispatch_text_key(ui: &App, text: &str) {
    ui.window().dispatch_event(WindowEvent::KeyPressed { text: text.into() });
}

fn dispatch_special_key(ui: &App, key: Key) {
    let text: SharedString = char::from(key).into();
    ui.window().dispatch_event(WindowEvent::KeyPressed { text });
}

/// 公共键盘 `input` 变体派发（keyboard.rs 调用）。
fn keyboard_key(w: &Weak<App>, id: &str) {
    let Some(ui) = w.upgrade() else { return };
    let g = ui.global::<FilesApp>();
    let input_vis = g.get_input_visible();
    let search_vis = g.get_search_visible();
    let editing = ui.global::<FilePreview>().get_edit_visible();
    if !input_vis && !search_vis && !editing {
        return;
    }
    match id {
        "Clear" => {
            if input_vis {
                input_changed(&ui, "");
                let g = ui.global::<FilesApp>();
                g.set_input_value("".into());
                if let Some(input) = state().input.as_mut() {
                    input.value.clear();
                }
            } else if search_vis {
                search_changed(w, &ui, "");
            }
        }
        "Hide" => {
            if editing {
                edit_toggle_kb(&ui);
            }
        }
        "Enter" => {
            if input_vis {
                if g.get_input_valid() {
                    input_confirm(w, &ui);
                }
            } else if editing {
                dispatch_special_key(&ui, Key::Return);
            }
        }
        "Tab" => {
            if editing {
                dispatch_text_key(&ui, "    ");
            }
        }
        "Space" => {
            if input_vis || search_vis || editing {
                dispatch_text_key(&ui, " ");
            }
        }
        "Backspace" => {
            if input_vis || search_vis || editing {
                dispatch_special_key(&ui, Key::Backspace);
            }
        }
        "Left" => {
            if input_vis || search_vis || editing {
                dispatch_special_key(&ui, Key::LeftArrow);
            }
        }
        "Right" => {
            if input_vis || search_vis || editing {
                dispatch_special_key(&ui, Key::RightArrow);
            }
        }
        other => {
            if other.chars().count() == 1 {
                dispatch_text_key(&ui, other);
            }
        }
    }
}

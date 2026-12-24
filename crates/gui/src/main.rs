//! marktext-reader GUI：egui 外壳，对应 MarkText desktop（Electron+Vue）。
//! 功能对照原版：侧栏文件树/已打开文件、标签页、目录、文件夹搜索、
//! 查找替换、主题、打字机/专注/源码模式、导出 HTML/PDF、偏好设置、
//! 命令面板、最近文件、文件监听、所见即所得块编辑、中文界面。

mod design;
mod highlight;
mod i18n;
mod pandoc;
mod pdf;
mod prefs;
mod reading;
mod search;
mod spell;
mod table_view;
mod themes;
mod web;

use eframe::egui::{
    self, text::LayoutJob, Color32, FontFamily, FontId, RichText, ScrollArea, TextFormat,
};
use highlight::{highlight, math_pretty, CodeColors};
use i18n::{strings, Lang};
use reader_core::model::{inlines_plain, Align, Block, Document, FootnoteDef, Inline};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant, SystemTime};
use themes::{Palette, THEMES};

// 主题表见 themes.rs（33 套：原版 32 个 *.theme.css + 默认 Light）

// ---------- 标签页 ----------
struct Tab {
    path: Option<PathBuf>,
    source: String,
    doc: Document,
    dirty: bool,
    undo: Vec<String>,
    redo: Vec<String>,
    disk_mtime: Option<SystemTime>,
    /// 上次已知磁盘内容哈希（打开/保存/用户确认保留我的时更新）。
    /// 保存前与磁盘实读哈希比对，mtime 相同但内容被外部改掉也能发现。
    disk_hash: Option<u64>,
    changed_on_disk: bool,
    scroll_to_block: Option<usize>,
    /// 内容修订号：每次 source 变更 +1，统计/查找/行号缓存以此失效，
    /// 避免每帧全文哈希/计数。
    rev: u64,
}
impl Tab {
    fn new(path: Option<PathBuf>, source: String) -> Self {
        let doc = reader_core::parse(&source);
        let disk_mtime = path
            .as_ref()
            .and_then(|p| std::fs::metadata(p).ok())
            .and_then(|m| m.modified().ok());
        // path 来自打开文件时 source 即磁盘内容；无 path 则无已知磁盘版本
        let disk_hash = path.as_ref().map(|_| content_hash(source.as_bytes()));
        Self {
            path,
            source,
            doc,
            dirty: false,
            undo: vec![],
            redo: vec![],
            disk_mtime,
            disk_hash,
            changed_on_disk: false,
            scroll_to_block: None,
            rev: 0,
        }
    }
    fn title(&self, untitled: &str) -> String {
        self.path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| untitled.to_string())
    }
    fn set_source(&mut self, src: String, record_undo: bool) {
        if record_undo {
            self.undo.push(self.source.clone());
            if self.undo.len() > 100 {
                self.undo.remove(0);
            }
            self.redo.clear();
        }
        self.doc = reader_core::parse(&src);
        self.source = src;
        self.dirty = true;
        self.rev += 1;
    }
}

// ---------- 数据保护纯逻辑（可测） ----------
fn content_hash(bytes: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut h);
    h.finish()
}

/// 磁盘当前版本与已知版本的关系（保存前实读比对，不只靠 watcher/mtime）
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum DiskState {
    Unchanged,
    SameAsSource,
    Changed,
    Deleted,
    Unknown,
}

fn disk_state(path: &Path, known_hash: Option<u64>, source: &str) -> DiskState {
    match std::fs::read(path) {
        Ok(bytes) => {
            let h = content_hash(&bytes);
            if Some(h) == known_hash {
                DiskState::Unchanged
            } else if h == content_hash(source.as_bytes()) {
                DiskState::SameAsSource
            } else {
                DiskState::Changed
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => DiskState::Deleted,
        Err(_) => DiskState::Unknown,
    }
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum SaveDecision {
    Write,
    RefuseConflict,
    SkipAutosave,
}

/// 保存决策：外部已改（Changed）时手动/自动都拒绝静默覆盖，须用户在
/// 冲突对话框选「保留我的」（确认已知磁盘版本）后才能覆盖；
/// 文件被删/读不了时自动保存跳过，手动保存允许重建/尝试写入并暴露错误。
fn save_decision(state: DiskState, autosave: bool, changed_on_disk: bool) -> SaveDecision {
    if autosave && changed_on_disk {
        return SaveDecision::SkipAutosave;
    }
    match state {
        DiskState::Unchanged | DiskState::SameAsSource => SaveDecision::Write,
        DiskState::Changed => SaveDecision::RefuseConflict,
        DiskState::Deleted | DiskState::Unknown => {
            if autosave {
                SaveDecision::SkipAutosave
            } else {
                SaveDecision::Write
            }
        }
    }
}

/// 把标签内容写到 path；只有写成功才更新 path/dirty/磁盘版本。
/// 另存为取消或写入失败时原 path 原样保留（BUG04）。
fn write_tab_source(tab: &mut Tab, path: PathBuf) -> std::io::Result<()> {
    reader_core::write_atomic(&path, tab.source.as_bytes())?; // 同目录临时+rename，崩溃不截断原文件（BUG17）
    tab.disk_hash = Some(content_hash(tab.source.as_bytes()));
    tab.disk_mtime = std::fs::metadata(&path)
        .ok()
        .and_then(|m| m.modified().ok());
    tab.path = Some(path);
    tab.dirty = false;
    tab.changed_on_disk = false;
    Ok(())
}

/// 用户选「保留我的」：把当前磁盘版本记为已知，之后的保存是知情覆盖；
/// 此后磁盘再被外部改动，哈希比对仍会再次拦下。
fn acknowledge_disk(tab: &mut Tab) {
    if let Some(p) = &tab.path {
        tab.disk_hash = std::fs::read(p).ok().map(|b| content_hash(&b));
        tab.disk_mtime = std::fs::metadata(p).ok().and_then(|m| m.modified().ok());
    }
    tab.changed_on_disk = false;
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum CloseAction {
    CloseNow,
    Confirm,
}
fn close_action(dirty: bool) -> CloseAction {
    if dirty {
        CloseAction::Confirm
    } else {
        CloseAction::CloseNow
    }
}
/// 关闭下标 closed 后 active 的新位置（new_len>=1，关最后一个会补未命名标签）
fn active_after_close(active: usize, closed: usize, new_len: usize) -> usize {
    let a = if closed < active { active - 1 } else { active };
    a.min(new_len.saturating_sub(1))
}
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum QuitAction {
    Allow,
    Confirm,
}
fn quit_action(any_dirty: bool, confirmed: bool) -> QuitAction {
    if any_dirty && !confirmed {
        QuitAction::Confirm
    } else {
        QuitAction::Allow
    }
}

/// 块编辑只去掉结尾换行、保留硬换行行尾空格（BUG18）：
/// trim_end() 会把 `foo  \n\n` 削成 `foo`，硬换行语义丢失。
fn trim_trailing_newlines(s: &str) -> &str {
    s.trim_end_matches(['\r', '\n'])
}

/// 脚注经 AST 序列化回 Markdown（保留粗体/链接/代码/列表等格式），
/// 不用 block_plain 纯文本化（BUG12）。
fn footnote_markdown(footnotes: &[FootnoteDef]) -> String {
    if footnotes.is_empty() {
        return String::new();
    }
    let md = Document {
        blocks: vec![],
        front_matter: None,
        footnotes: footnotes.to_vec(),
    }
    .to_markdown();
    trim_trailing_newlines(&md).to_string()
}

/// 块编辑后重组整篇：编辑块用用户输入，其余块与脚注经 AST 回导出。
fn rebuild_source(doc: &Document, edited_idx: usize, edited_text: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(fm) = &doc.front_matter {
        let fence = match fm.style.as_str() {
            "+" => "+++",
            ";" => ";;;",
            _ => "---",
        };
        parts.push(format!("{fence}\n{}\n{fence}", fm.text));
    }
    for (i, b) in doc.blocks.iter().enumerate() {
        if i == edited_idx {
            parts.push(trim_trailing_newlines(edited_text).to_string());
        } else {
            let single = Document {
                blocks: vec![b.clone()],
                front_matter: None,
                footnotes: vec![],
            };
            parts.push(trim_trailing_newlines(&single.to_markdown()).to_string());
        }
    }
    let fns = footnote_markdown(&doc.footnotes);
    if !fns.is_empty() {
        parts.push(fns);
    }
    parts.join("\n\n") + "\n"
}

// ---------- 选区格式化纯逻辑（可测） ----------
/// 字符下标 -> 字节下标（越界钳到末尾）。
fn char_to_byte(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or(s.len())
}
fn byte_to_char(s: &str, byte_idx: usize) -> usize {
    s[..byte_idx.min(s.len())].chars().count()
}

/// 用 before/after 包裹字符选区 [start,end)；无选区（start==end）在光标处
/// 插入一对标记。返回 (新文本, 新选区字符区间)——新选区仍选中原文，
/// 可连按 Ctrl+B/Ctrl+I 叠加。选区已带同一对标记时则去掉（toggle）。
fn wrap_range(
    text: &str,
    start: usize,
    end: usize,
    before: &str,
    after: &str,
) -> (String, usize, usize) {
    let (lo, hi) = (start.min(end), start.max(end));
    let b_lo = char_to_byte(text, lo);
    let b_hi = char_to_byte(text, hi);
    let sel = &text[b_lo..b_hi];
    if !after.is_empty()
        && sel.len() >= before.len() + after.len()
        && sel.starts_with(before)
        && sel.ends_with(after)
    {
        let inner = &sel[before.len()..sel.len() - after.len()];
        let out = format!("{}{}{}", &text[..b_lo], inner, &text[b_hi..]);
        return (out, lo, lo + inner.chars().count());
    }
    let out = format!("{}{before}{sel}{after}{}", &text[..b_lo], &text[b_hi..]);
    let shift = before.chars().count();
    (out, lo + shift, hi + shift)
}

/// 给选区覆盖的每一行加行首前缀（标题/引用/列表）；已有该前缀则去掉。
fn prefix_lines(text: &str, start: usize, end: usize, prefix: &str) -> (String, usize, usize) {
    let (lo, hi) = (start.min(end), start.max(end));
    let b_lo = char_to_byte(text, lo);
    let line_start = text[..b_lo].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let b_hi = char_to_byte(text, hi);
    let line_end = text[b_hi..]
        .find('\n')
        .map(|i| b_hi + i)
        .unwrap_or(text.len());
    let block = &text[line_start..line_end];
    let lines: Vec<&str> = block.split('\n').collect();
    let all_prefixed = lines.iter().all(|l| l.starts_with(prefix));
    let new_block = lines
        .iter()
        .map(|l| {
            if all_prefixed {
                l[prefix.len()..].to_string()
            } else if l.starts_with(prefix) {
                l.to_string()
            } else {
                format!("{prefix}{l}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let out = format!("{}{}{}", &text[..line_start], new_block, &text[line_end..]);
    let new_lo = byte_to_char(&out, line_start);
    let new_hi = new_lo + new_block.chars().count();
    (out, new_lo, new_hi)
}

/// 把待定位选区（查找跳转/格式后保持选区）应用到编辑框并滚动可见。
fn apply_pending_cursor(
    out: &mut egui::text_edit::TextEditOutput,
    ui: &egui::Ui,
    pending: (usize, usize),
) {
    use egui::text::{CCursor, CCursorRange};
    let range = CCursorRange::two(CCursor::new(pending.0), CCursor::new(pending.1));
    out.state.cursor.set_char_range(Some(range));
    out.state.clone().store(ui.ctx(), out.response.id);
    out.response.request_focus();
    let rect = out
        .galley
        .pos_from_cursor(CCursor::new(pending.0))
        .translate(out.galley_pos.to_vec2());
    ui.scroll_to_rect(rect, Some(egui::Align::Center));
}

/// 查找输入框统一配置：return_key(None) 防止单行 TextEdit 先 surrender_focus，
/// 否则调用方随后检查 has_focus() 必为 false（回车不跳转且丢焦点的根因）。
fn find_input(text: &mut String) -> egui::TextEdit<'_> {
    egui::TextEdit::singleline(text)
        .id(egui::Id::new("find-input"))
        .return_key(None)
}

/// 查找框回车处理：查找框聚焦且本帧按下 Enter 时返回跳转方向（-1/+1），
/// 并从 input events 消费掉 Enter，避免穿透给阅读态分块或获得焦点的按钮。
/// 组字（IME preedit）期间只消费不跳转，避免拼音选字误触发查找。
fn find_bar_enter_dir(ui: &egui::Ui, find_resp: &egui::Response, ime_preedit: bool) -> Option<i32> {
    // Shift 取 Enter 事件自身携带的 modifiers（与 TextEdit 事件过滤同口径）
    let enter_shift = ui.input(|i| {
        i.events.iter().find_map(|e| match e {
            egui::Event::Key {
                key: egui::Key::Enter,
                pressed: true,
                modifiers,
                ..
            } => Some(modifiers.shift),
            _ => None,
        })
    });
    let (Some(shift), true) = (enter_shift, find_resp.has_focus()) else {
        return None;
    };
    ui.input_mut(|i| {
        i.events.retain(|e| {
            !matches!(
                e,
                egui::Event::Key {
                    key: egui::Key::Enter,
                    pressed: true,
                    ..
                }
            )
        });
    });
    if ime_preedit {
        None
    } else {
        Some(if shift { -1 } else { 1 })
    }
}

/// 拖动定位时指针纵坐标相对目标块的位置策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DragY {
    Inside,
    TopEdge,
    BottomEdge,
}

/// 在已渲染阅读块矩形列表 `(块下标, 矩形)` 中按指针 y 选目标阅读块。
/// 块内命中取该块；块间缝隙、非阅读块区域（不在列表中）与左右页边
/// 按最近边界吸附；首块之上取首块顶、末块之下取末块底。平局取靠上块。
fn locate_drag_block(rows: &[(usize, egui::Rect)], pos_y: f32) -> Option<(usize, DragY)> {
    let first = rows.first()?;
    let last = rows.last()?;
    if pos_y < first.1.top() {
        return Some((first.0, DragY::TopEdge));
    }
    if pos_y > last.1.bottom() {
        return Some((last.0, DragY::BottomEdge));
    }
    let mut best: Option<(usize, DragY, f32)> = None;
    for &(idx, r) in rows {
        if pos_y >= r.top() && pos_y <= r.bottom() {
            return Some((idx, DragY::Inside));
        }
        let (kind, d) = if pos_y < r.top() {
            (DragY::TopEdge, r.top() - pos_y)
        } else {
            (DragY::BottomEdge, pos_y - r.bottom())
        };
        if best.map(|(_, _, bd)| d < bd).unwrap_or(true) {
            best = Some((idx, kind, d));
        }
    }
    best.map(|(idx, kind, _)| (idx, kind))
}

/// 块高估算（虚拟化占位）：按 Markdown 文本量估行数。
/// 实测高度渲染后回填缓存，估算只用于未渲染过的块。
fn estimate_block_height(block: &Block, content_w: f32, font_size: f32) -> f32 {
    let single = Document {
        blocks: vec![block.clone()],
        front_matter: None,
        footnotes: vec![],
    };
    let text = single.to_markdown();
    let chars = text.chars().count().max(1) as f32;
    // 中文约 1 字宽 = font_size，英文约 0.55；取 0.8 折中
    let per_line = (content_w / (font_size * 0.8)).max(8.0);
    let hard_lines = text.lines().count().max(1) as f32;
    let lines = (chars / per_line).ceil().max(hard_lines);
    (lines * font_size * 1.5 + 8.0).max(font_size * 1.5)
}

/// 块矩形是否在可见区（含 overscan 预渲染边距）内。
fn block_visible(block_top: f32, height: f32, clip_top: f32, clip_bottom: f32) -> bool {
    const OVERSCAN: f32 = 800.0;
    block_top + height >= clip_top - OVERSCAN && block_top <= clip_bottom + OVERSCAN
}

/// 拖放可接受：文件夹，或 .md/.markdown/.txt 文件（大小写不敏感）。
fn drop_acceptable(path: &Path) -> bool {
    if path.is_dir() {
        return true;
    }
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| matches!(e.to_ascii_lowercase().as_str(), "md" | "markdown" | "txt"))
        .unwrap_or(false)
}

/// 快捷键动作（对照原版 keybindingsWindows.ts 语义）。
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum KeyAction {
    Save,
    SaveAs,
    OpenFile,
    OpenFolder,
    NewTab,
    NewWindow,
    CloseTab,
    NextTab,
    PrevTab,
    ToggleSource,
    ToggleSidebar,
    ToggleToc,
    Bold,
    Italic,
    Underline,
    InlineCode,
    BulletList,
    OrderedList,
    QuoteBlock,
    CodeFence,
    Undo,
    Redo,
    Find,
    Replace,
    FindInFolder,
    FindNext,
    FindPrev,
    CommandPalette,
    Preferences,
    Quit,
    Typewriter,
    FocusMode,
    BlockApplyNext,
    // Ctrl+Alt 组合（原版 keybindingsWindows）
    ExportPdf,
    Duplicate,
    MathBlock,
    HtmlBlock,
    TaskList,
    LooseList,
    FrontMatter,
    ReadOnly,
    // 其余原版组合
    CreateParagraph,
    DeleteParagraph,
    Table,
    HorizontalLine,
    Highlight,
    InlineMath,
    Strike,
    Hyperlink,
    Image,
    Fullscreen,
    Minimize,
    SwitchTab(u8),
}

/// 修饰键必须精确匹配：Ctrl+Shift+S 是另存为、绝不误触发保存；
/// Ctrl+Shift+Z 是重做、不是撤销。alt 组合只认原版已定义的少数。
fn key_action(ctrl: bool, shift: bool, alt: bool, key: egui::Key) -> Option<KeyAction> {
    use egui::Key::*;
    if alt {
        // 只认原版 Ctrl+Alt 已定义组合；Alt 单独/AltGr 字符不拦截
        if !ctrl || shift {
            return None;
        }
        return Some(match key {
            E => KeyAction::ExportPdf,
            D => KeyAction::Duplicate,
            N => KeyAction::MathBlock,
            H => KeyAction::HtmlBlock,
            X => KeyAction::TaskList,
            L => KeyAction::LooseList,
            Y => KeyAction::FrontMatter,
            R => KeyAction::ReadOnly,
            _ => return None,
        });
    }
    if !ctrl {
        return match (shift, key) {
            (false, F3) => Some(KeyAction::FindNext),
            (true, F3) => Some(KeyAction::FindPrev),
            (false, F11) => Some(KeyAction::Fullscreen),
            _ => None,
        };
    }
    Some(match (shift, key) {
        (false, S) => KeyAction::Save,
        (true, S) => KeyAction::SaveAs,
        (false, O) => KeyAction::OpenFile,
        (true, O) => KeyAction::OpenFolder,
        (false, T) => KeyAction::NewTab,
        (false, N) => KeyAction::NewWindow,
        (false, W) => KeyAction::CloseTab,
        (false, Tab) => KeyAction::NextTab,
        (true, Tab) => KeyAction::PrevTab,
        (false, E) => KeyAction::ToggleSource,
        (false, J) => KeyAction::ToggleSidebar,
        (true, J) => KeyAction::FocusMode,
        (false, K) => KeyAction::ToggleToc,
        (true, K) => KeyAction::CodeFence,
        (false, B) => KeyAction::Bold,
        (false, I) => KeyAction::Italic,
        (false, U) => KeyAction::Underline,
        (false, Backtick) => KeyAction::InlineCode,
        (false, H) => KeyAction::BulletList,
        (false, G) => KeyAction::OrderedList,
        (true, G) => KeyAction::Typewriter,
        (true, Q) => KeyAction::QuoteBlock,
        (false, Q) => KeyAction::Quit,
        (false, Z) => KeyAction::Undo,
        (true, Z) => KeyAction::Redo,
        (false, Y) => KeyAction::Redo,
        (false, F) => KeyAction::Find,
        (true, F) => KeyAction::FindInFolder,
        (false, R) => KeyAction::Replace,
        (false, P) => KeyAction::CommandPalette,
        (true, P) => KeyAction::CommandPalette,
        (false, Comma) => KeyAction::Preferences,
        (false, Enter) => KeyAction::BlockApplyNext,
        (true, N) => KeyAction::CreateParagraph,
        (true, D) => KeyAction::DeleteParagraph,
        (true, T) => KeyAction::Table,
        (true, U) => KeyAction::HorizontalLine,
        (true, H) => KeyAction::Highlight,
        (true, M) => KeyAction::InlineMath,
        (false, D) => KeyAction::Strike,
        (false, L) => KeyAction::Hyperlink,
        (true, I) => KeyAction::Image,
        (false, M) => KeyAction::Minimize,
        (false, PageDown) => KeyAction::NextTab,
        (false, PageUp) => KeyAction::PrevTab,
        (false, Num1) => KeyAction::SwitchTab(0),
        (false, Num2) => KeyAction::SwitchTab(1),
        (false, Num3) => KeyAction::SwitchTab(2),
        (false, Num4) => KeyAction::SwitchTab(3),
        (false, Num5) => KeyAction::SwitchTab(4),
        (false, Num6) => KeyAction::SwitchTab(5),
        (false, Num7) => KeyAction::SwitchTab(6),
        (false, Num8) => KeyAction::SwitchTab(7),
        _ => return None,
    })
}

#[derive(PartialEq, Clone, Copy)]
enum SideTab {
    Files,
    Search,
    Toc,
}
#[derive(PartialEq, Clone, Copy)]
enum Mode {
    Wysiwyg,
    Source,
}

/// 查找匹配缓存：(标签下标, rev, 查找串, 选项, 匹配字节区间)
type FindCache = (usize, u64, String, search::SearchOptions, Vec<(usize, usize)>);
/// 本帧已渲染阅读块的几何信息：(顶层块下标, Label 矩形, galley)
type ReadingBlockGeom = (usize, egui::Rect, std::sync::Arc<egui::text::Galley>);
/// 文件树目录缓存条目：(mtime, 条目, canonical, 是否符号链接)
type SpellCache = ((usize, u64), Vec<(String, usize)>);
type DirCacheEntry = (Option<SystemTime>, Vec<PathBuf>, Option<PathBuf>, bool);

struct App {
    tabs: Vec<Tab>,
    active: usize,
    folder: Option<PathBuf>,
    expanded: HashSet<PathBuf>,
    side_tab: SideTab,
    show_sidebar: bool,
    mode: Mode,
    typewriter: bool,
    focus_mode: bool,
    theme_idx: usize,
    lang: Lang,
    font_size: f32,
    line_height: f32,
    max_width: f32,
    auto_save: bool,
    show_line_numbers: bool,
    show_settings: bool,
    show_find: bool,
    find_text: String,
    replace_text: String,
    case_sensitive: bool,
    search_regex: bool,
    search_whole_word: bool,
    follow_system_theme: bool,
    light_theme_idx: usize,
    dark_theme_idx: usize,
    spell_enabled: bool,
    spell_no_underline: bool,
    spell_lang: String,
    spell: spell::SpellChecker,
    show_spell_panel: bool,
    spell_cache: Option<SpellCache>,
    show_pandoc: bool,
    pandoc_path: String,
    pandoc_detected: Option<Option<(PathBuf, String)>>, // None=未检测
    prefs_saved: prefs::Preferences,
    prefs_dirty_since: Option<Instant>,
    folder_query: String,
    folder_results: Vec<(PathBuf, usize, String)>,
    command_open: bool,
    command_text: String,
    recent: Vec<PathBuf>,
    status: String,
    editing_block: Option<usize>,
    block_edit_text: String,
    textures: HashMap<String, Option<egui::TextureHandle>>,
    texture_order: VecDeque<String>, // LRU 顺序（旧->新），与 textures 同步清理
    watcher_rx: Option<Receiver<PathBuf>>,
    _watcher: Option<notify::RecommendedWatcher>,
    last_autosave: Instant,
    /// 待确认关闭的 dirty 标签下标（保存/不保存/取消对话框）
    pending_close: Option<usize>,
    /// 退出保护对话框是否打开；quit_confirmed 后放行窗口关闭
    pending_quit: bool,
    quit_confirmed: bool,
    screenshot_path: Option<PathBuf>,
    frames: u32,
    // --- 第一批交互改动状态 ---
    /// 块编辑框下一帧自动聚焦
    block_focus_pending: bool,
    /// 查找框下一帧自动聚焦
    find_focus_pending: bool,
    /// 源码/块编辑框最近选区（字符区间），格式快捷键作用于此
    source_selection: Option<(usize, usize)>,
    block_selection: Option<(usize, usize)>,
    /// 待应用到源码编辑框的选区（查找跳转），字符区间
    pending_source_cursor: Option<(usize, usize)>,
    pending_block_cursor: Option<(usize, usize)>,
    /// 查找当前项下标（None=未定位）
    find_current: Option<usize>,
    /// 查找匹配缓存：(标签下标, rev, 查找串, 选项, 匹配字节区间)
    find_cache: Option<FindCache>,
    /// 状态栏统计缓存：(标签下标, rev, 字数, 字符数, 段落数)
    stats_cache: Option<(usize, u64, usize, usize, usize)>,
    /// 行号串缓存：(标签下标, rev, 文本)
    line_numbers_cache: Option<(usize, u64, String)>,
    /// 文件树目录缓存：目录 -> (mtime, 条目, canonical, 是否符号链接)
    dir_cache: HashMap<PathBuf, DirCacheEntry>,
    /// 命令面板文件清单缓存（打开时刷新，不每帧全树扫描）
    command_files: Vec<PathBuf>,
    command_files_stale: bool,
    /// 文件夹搜索防抖：输入后停顿才真扫
    folder_search_pending_since: Option<Instant>,
    /// 源码打字防抖解析：停顿后才全文 parse
    pending_parse_since: Option<Instant>,
    /// 块高缓存（虚拟化）：(标签, rev, 宽度x10, 字号x10, 每块高度)
    /// 可见块实测回填，不可见块用估算高度占位，不渲染不克隆。
    block_heights: Option<(usize, u64, u32, u32, Vec<f32>)>,
    /// 上一帧 update 耗时 ms（状态栏显示，真机延迟证据）
    frame_ms: f32,
    /// IME 拼音组字中（preedit 非空）：Esc/自动保存保护
    ime_preedit: bool,
    /// 只读模式（Ctrl+Alt+R）
    read_only: bool,
    /// 阅读态光标/选区（架构实验，见 reading.rs）
    reading_cursor: Option<reading::ReadingCursor>,
    /// 查找当前项在阅读态的位置 (块, 起字符, 止字符)
    find_current_range: Option<(usize, usize, usize)>,
    /// 阅读态鼠标拖选会话进行中（左键按下起点在阅读块内且尚未松开）
    reading_drag_active: bool,
    /// 本帧已渲染的阅读块几何，供跨控件拖动时定位指针所在块
    reading_block_geoms: Vec<ReadingBlockGeom>,
    /// 表格手动列宽（纯视图内存状态，绝不写入 source / 标 dirty）
    table_widths: HashMap<egui::Id, Vec<f32>>,
    /// 表格自然宽度与 galley/行高缓存（有界，防内存膨胀）
    table_caches: HashMap<egui::Id, TableViewCache>,
}

/// 表格视图缓存：空闲帧直接复用 galley 与行高，不重排文本。
struct TableViewCache {
    rev: u64,
    fs_bits: u32,
    natural: Vec<f32>,
    laid_out: bool,
    l_fs_bits: u32,
    l_theme: usize,
    l_widths_q: Vec<u32>,
    l_row_count: usize,
    galleys: Vec<Option<std::sync::Arc<egui::text::Galley>>>,
    row_heights: Vec<f32>,
}

impl Default for TableViewCache {
    fn default() -> Self {
        Self {
            rev: u64::MAX,
            fs_bits: 0,
            natural: Vec::new(),
            laid_out: false,
            l_fs_bits: 0,
            l_theme: usize::MAX,
            l_widths_q: Vec::new(),
            l_row_count: usize::MAX,
            galleys: Vec::new(),
            row_heights: Vec::new(),
        }
    }
}

#[allow(dead_code)] // 返回值主要供测试与调用方扩展读取几何信息
struct TableRenderInfo {
    rect: egui::Rect,
    widths: Vec<f32>,
}


impl App {
    fn new(initial: Vec<PathBuf>, screenshot_path: Option<PathBuf>) -> Self {
        let pref = prefs::Preferences::load();
        let mut app = Self {
            tabs: vec![],
            active: 0,
            folder: None,
            expanded: HashSet::new(),
            side_tab: SideTab::Files,
            show_sidebar: pref.show_sidebar,
            mode: if pref.source_mode {
                Mode::Source
            } else {
                Mode::Wysiwyg
            },
            typewriter: pref.typewriter,
            focus_mode: pref.focus_mode,
            theme_idx: themes::theme_index(&pref.theme_id).unwrap_or(0),
            lang: if pref.language == "en" {
                Lang::En
            } else {
                Lang::Zh
            },
            font_size: pref.font_size,
            line_height: pref.line_height,
            max_width: pref.max_width,
            auto_save: pref.auto_save,
            show_line_numbers: pref.show_line_numbers,
            show_settings: false,
            show_find: false,
            find_text: String::new(),
            replace_text: String::new(),
            case_sensitive: pref.search_case_sensitive,
            search_regex: pref.search_regex,
            search_whole_word: pref.search_whole_word,
            follow_system_theme: pref.follow_system_theme,
            light_theme_idx: themes::theme_index(&pref.light_theme_id)
                .unwrap_or_else(|| themes::first_of(false)),
            dark_theme_idx: themes::theme_index(&pref.dark_theme_id)
                .unwrap_or_else(|| themes::first_of(true)),
            spell_enabled: pref.spellchecker_enabled,
            spell_no_underline: pref.spellchecker_no_underline,
            spell_lang: pref.spellchecker_language.clone(),
            spell: spell::SpellChecker::new(spell::load_custom_dictionary()),
            show_spell_panel: false,
            spell_cache: None,
            show_pandoc: pref.show_pandoc_convert,
            pandoc_path: pref.pandoc_path.clone(),
            pandoc_detected: None,
            prefs_saved: pref.clone(),
            prefs_dirty_since: None,
            folder_query: String::new(),
            folder_results: vec![],
            command_open: false,
            command_text: String::new(),
            recent: load_recent(),
            status: String::new(),
            editing_block: None,
            block_edit_text: String::new(),
            textures: HashMap::new(),
            texture_order: VecDeque::new(),
            watcher_rx: None,
            _watcher: None,
            last_autosave: Instant::now(),
            pending_close: None,
            pending_quit: false,
            quit_confirmed: false,
            screenshot_path,
            frames: 0,
            block_focus_pending: false,
            find_focus_pending: false,
            source_selection: None,
            block_selection: None,
            pending_source_cursor: None,
            pending_block_cursor: None,
            find_current: None,
            find_cache: None,
            stats_cache: None,
            line_numbers_cache: None,
            dir_cache: HashMap::new(),
            command_files: vec![],
            command_files_stale: true,
            folder_search_pending_since: None,
            pending_parse_since: None,
            block_heights: None,
            frame_ms: 0.0,
            ime_preedit: false,
            read_only: false,
            reading_cursor: None,
            find_current_range: None,
            reading_drag_active: false,
            reading_block_geoms: Vec::new(),
            table_widths: HashMap::new(),
            table_caches: HashMap::new(),
        };
        for p in initial {
            if p.is_dir() {
                app.open_folder(p);
            } else {
                app.open_file(p);
            }
        }
        if app.tabs.is_empty() {
            app.tabs
                .push(Tab::new(None, "# 未命名\n\n开始写作…\n".into()));
        }
        app
    }

    fn pal(&self) -> Palette {
        // muted/accent 经 WCAG AA 对比度修正（多套移植主题原值仅 ~3:1）
        design::accessible_palette(THEMES[self.theme_idx])
    }

    fn open_file(&mut self, path: PathBuf) {
        if let Some(i) = self
            .tabs
            .iter()
            .position(|t| t.path.as_deref() == Some(path.as_path()))
        {
            self.active = i;
            return;
        }
        // 大文件先查大小再读（与 core/安卓共用上限，BUG32）；字节走
        // decode_bytes，GBK/UTF-16 文件也能打开（旧版 read_to_string 直接报错）
        let read = std::fs::metadata(&path)
            .and_then(|m| {
                reader_core::check_input_size(m.len() as usize)
                    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
            })
            .and_then(|()| std::fs::read(&path));
        match read {
            Ok(bytes) => {
                let raw_hash = content_hash(&bytes);
                let src = reader_core::decode_bytes(&bytes);
                self.tabs.push(Tab::new(Some(path.clone()), src));
                // disk_hash 记原始字节哈希（GBK 解码后文本哈希与磁盘字节不一致，
                // 否则保存前冲突检查会误报外部修改）
                if let Some(t) = self.tabs.last_mut() {
                    t.disk_hash = Some(raw_hash);
                }
                self.active = self.tabs.len() - 1;
                self.recent.retain(|p| p != &path);
                self.recent.insert(0, path);
                self.recent.truncate(15);
                save_recent(&self.recent);
                self.start_watcher();
            }
            Err(e) => self.status = format!("{}: {e}", path.display()),
        }
    }

    fn open_folder(&mut self, path: PathBuf) {
        self.expanded.insert(path.clone());
        self.folder = Some(path);
        self.dir_cache.clear();
        self.command_files_stale = true;
        self.start_watcher();
    }

    /// 源码防抖解析到期/切模式/导出前调用：把 doc 追上 source。
    fn flush_parse(&mut self) {
        if self.pending_parse_since.take().is_some() {
            let tab = &mut self.tabs[self.active];
            tab.doc = reader_core::parse(&tab.source);
        }
    }

    /// 目录条目（带缓存）：mtime 未变直接用缓存，不每帧 read_dir+排序。
    /// watcher 事件与打开新文件夹时整表失效（见 poll_watcher/open_folder）。
    fn list_dir_cached(&mut self, dir: &Path) -> Vec<PathBuf> {
        let mtime = std::fs::metadata(dir).and_then(|m| m.modified()).ok();
        if let Some((m, entries, _, _)) = self.dir_cache.get(dir) {
            if *m == mtime && mtime.is_some() {
                return entries.clone();
            }
        }
        let entries = list_dir(dir);
        let canon = std::fs::canonicalize(dir).ok();
        let link = is_symlink(dir);
        self.dir_cache
            .insert(dir.to_path_buf(), (mtime, entries.clone(), canon, link));
        entries
    }

    /// 文件树目录动作（canonical/符号链接走缓存，不每帧 syscall）。
    fn tree_dir_action_cached(
        &mut self,
        path: &Path,
        depth: usize,
        ancestors: &[PathBuf],
    ) -> TreeDir {
        if depth >= MAX_TREE_DEPTH {
            return TreeDir::TooDeep;
        }
        let (_, _, canon, link) = match self.dir_cache.get(path) {
            Some(e) => e.clone(),
            None => {
                let _ = self.list_dir_cached(path);
                self.dir_cache.get(path).cloned().unwrap_or_default()
            }
        };
        if link {
            TreeDir::Symlink
        } else if canon.map(|c| ancestors.contains(&c)).unwrap_or(false) {
            TreeDir::Cycle
        } else {
            TreeDir::Expand
        }
    }

    /// 文件监听（原版 chokidar watcher 的对应物）：监听文件夹+已打开文件，
    /// 外部变更时未修改的标签自动重载，已修改的提示。
    fn start_watcher(&mut self) {
        use notify::Watcher;
        let (tx, rx) = channel::<PathBuf>();
        let mut watcher =
            match notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
                if let Ok(ev) = res {
                    for p in ev.paths {
                        let _ = tx.send(p);
                    }
                }
            }) {
                Ok(w) => w,
                Err(_) => return,
            };
        if let Some(f) = &self.folder {
            let _ = watcher.watch(f, notify::RecursiveMode::Recursive);
        }
        for t in &self.tabs {
            if let Some(p) = &t.path {
                if let Some(parent) = p.parent() {
                    let _ = watcher.watch(parent, notify::RecursiveMode::NonRecursive);
                }
            }
        }
        self.watcher_rx = Some(rx);
        self._watcher = Some(watcher);
    }

    fn poll_watcher(&mut self, ctx: &egui::Context) {
        let mut changed: Vec<PathBuf> = vec![];
        if let Some(rx) = &self.watcher_rx {
            // 单帧最多处理 8192 个事件，余下下一帧（事件洪水不卡死一帧）
            while changed.len() < 8192 {
                match rx.try_recv() {
                    Ok(p) => changed.push(p),
                    Err(_) => break,
                }
            }
        }
        if changed.is_empty() {
            return;
        }
        // 磁盘有变更：文件树/命令面板缓存失效，下帧重读
        self.dir_cache.clear();
        self.command_files_stale = true;
        ctx.request_repaint();
        changed.sort();
        changed.dedup();
        for p in changed {
            for tab in &mut self.tabs {
                if tab.path.as_deref() == Some(p.as_path()) {
                    let mtime = std::fs::metadata(&p).ok().and_then(|m| m.modified().ok());
                    // 不以 mtime 为门：外部工具保留 mtime 改内容时单靠 mtime 漏检，
                    // 内容哈希才是判据（BUG37）；自己保存的回声哈希一致、不会误报
                    // 内容哈希与已知版本/当前内容一致（如 touch、自己保存的回声）不算冲突
                    match disk_state(&p, tab.disk_hash, &tab.source) {
                        DiskState::Unchanged | DiskState::SameAsSource => {
                            tab.disk_mtime = mtime;
                            acknowledge_disk(tab);
                        }
                        _ if tab.dirty => {
                            tab.changed_on_disk = true;
                        }
                        _ => {
                            let bytes = std::fs::metadata(&p)
                                .ok()
                                .filter(|m| reader_core::check_input_size(m.len() as usize).is_ok())
                                .and_then(|_| std::fs::read(&p).ok());
                            if let Some(bytes) = bytes {
                                let src = reader_core::decode_bytes(&bytes);
                                tab.doc = reader_core::parse(&src);
                                tab.disk_hash = Some(content_hash(&bytes));
                                tab.source = src;
                                tab.rev += 1;
                                tab.disk_mtime = mtime;
                            }
                        }
                    }
                }
            }
        }
    }

    /// 保存指定标签，返回是否已落盘。保存前实读磁盘哈希与已知版本比对：
    /// 外部改过则拒绝静默覆盖并弹冲突对话框（自动保存同样受此约束，BUG03）。
    fn save_tab(&mut self, idx: usize, autosave: bool) -> bool {
        let s = strings(self.lang);
        let Some(tab) = self.tabs.get_mut(idx) else {
            return false;
        };
        if tab.path.is_none() {
            // 未命名：走另存为选路径（自动保存不弹框）
            return !autosave && self.save_as_tab(idx);
        }
        let path = tab.path.clone().unwrap();
        let state = disk_state(&path, tab.disk_hash, &tab.source);
        match save_decision(state, autosave, tab.changed_on_disk) {
            SaveDecision::Write => {}
            SaveDecision::RefuseConflict => {
                tab.changed_on_disk = true;
                self.status = if self.lang == Lang::Zh {
                    format!(
                        "“{}”已在磁盘上被外部修改，未覆盖；请在提示中选择重新加载或保留我的",
                        tab.title(s.untitled)
                    )
                } else {
                    format!(
                        "“{}” changed on disk; not overwritten",
                        tab.title(s.untitled)
                    )
                };
                return false;
            }
            SaveDecision::SkipAutosave => {
                if state == DiskState::Deleted {
                    tab.changed_on_disk = true;
                }
                self.status = if self.lang == Lang::Zh {
                    format!(
                        "自动保存已跳过“{}”（磁盘版本有冲突）",
                        tab.title(s.untitled)
                    )
                } else {
                    format!(
                        "Autosave skipped “{}” (disk conflict)",
                        tab.title(s.untitled)
                    )
                };
                return false;
            }
        }
        match write_tab_source(tab, path.clone()) {
            Ok(()) => {
                self.status = format!("{} {}", s.saved, path.display());
                true
            }
            Err(e) => {
                self.status = format!("{e}");
                false
            }
        }
    }

    fn save_active(&mut self) -> bool {
        self.save_tab(self.active, false)
    }

    /// 另存为：先选路径、写成功后才更新标签 path；取消/失败原路径不丢（BUG04）。
    /// 用户在对话框明确选中的目标（含覆盖已有文件）视为知情，不再查冲突。
    fn save_as_tab(&mut self, idx: usize) -> bool {
        let s = strings(self.lang);
        let Some(tab) = self.tabs.get(idx) else {
            return false;
        };
        let default_name = tab
            .path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "未命名.md".into());
        let mut dialog = rfd::FileDialog::new()
            .add_filter("Markdown", &["md", "markdown"])
            .set_file_name(default_name);
        if let Some(dir) = tab.path.as_ref().and_then(|p| p.parent()) {
            dialog = dialog.set_directory(dir);
        }
        let Some(chosen) = dialog.save_file() else {
            return false;
        };
        // 目标已在另一标签打开：拒绝，避免两标签互相静默覆盖
        let chosen_canon = std::fs::canonicalize(&chosen).ok();
        let dup = self.tabs.iter().enumerate().any(|(i, t)| {
            i != idx
                && t.path.as_ref().is_some_and(|p| {
                    p == &chosen
                        || (chosen_canon.is_some() && std::fs::canonicalize(p).ok() == chosen_canon)
                })
        });
        if dup {
            self.status = if self.lang == Lang::Zh {
                format!("“{}”已在另一个标签中打开，未另存", chosen.display())
            } else {
                format!("“{}” is open in another tab; not saved", chosen.display())
            };
            return false;
        }
        match write_tab_source(&mut self.tabs[idx], chosen.clone()) {
            Ok(()) => {
                self.status = format!("{} {}", s.saved, chosen.display());
                self.start_watcher();
                true
            }
            Err(e) => {
                self.status = format!("{e}");
                false
            }
        }
    }

    fn save_as_active(&mut self) -> bool {
        self.save_as_tab(self.active)
    }

    /// 请求关闭标签：dirty 先确认（保存/不保存/取消），干净直接关（BUG05）。
    fn request_close(&mut self, idx: usize) {
        match self.tabs.get(idx) {
            Some(tab) if close_action(tab.dirty) == CloseAction::Confirm => {
                self.pending_close = Some(idx);
            }
            Some(_) => self.close_tab_now(idx),
            None => {}
        }
    }

    fn close_tab_now(&mut self, idx: usize) {
        if idx >= self.tabs.len() {
            return;
        }
        let was_active = idx == self.active;
        self.tabs.remove(idx);
        if self.tabs.is_empty() {
            self.tabs.push(Tab::new(None, String::new()));
        }
        self.active = active_after_close(self.active, idx, self.tabs.len());
        if was_active {
            self.editing_block = None;
        }
        self.pending_close = self.pending_close.and_then(|p| match p.cmp(&idx) {
            std::cmp::Ordering::Equal => None,
            std::cmp::Ordering::Greater => Some(p - 1),
            std::cmp::Ordering::Less => Some(p),
        });
    }

    /// 保存全部 dirty 标签（退出保护用）；任一失败/取消则中止并切到该标签。
    fn save_all_dirty(&mut self) -> bool {
        for i in 0..self.tabs.len() {
            if self.tabs[i].dirty && !self.save_tab(i, false) {
                self.active = i;
                return false;
            }
        }
        true
    }

    fn current_prefs(&self) -> prefs::Preferences {
        prefs::Preferences {
            theme_id: THEMES[self.theme_idx].id.to_string(),
            follow_system_theme: self.follow_system_theme,
            light_theme_id: THEMES[self.light_theme_idx].id.to_string(),
            dark_theme_id: THEMES[self.dark_theme_idx].id.to_string(),
            language: if self.lang == Lang::En {
                "en".into()
            } else {
                "zh".into()
            },
            font_size: self.font_size,
            line_height: self.line_height,
            max_width: self.max_width,
            auto_save: self.auto_save,
            show_line_numbers: self.show_line_numbers,
            show_sidebar: self.show_sidebar,
            typewriter: self.typewriter,
            focus_mode: self.focus_mode,
            source_mode: self.mode == Mode::Source,
            spellchecker_enabled: self.spell_enabled,
            spellchecker_no_underline: self.spell_no_underline,
            spellchecker_language: self.spell_lang.clone(),
            search_regex: self.search_regex,
            search_case_sensitive: self.case_sensitive,
            search_whole_word: self.search_whole_word,
            show_pandoc_convert: self.show_pandoc,
            pandoc_path: self.pandoc_path.clone(),
        }
    }

    /// 偏好变更后防抖 600ms 落盘（拖滑杆不狂写文件）。
    fn persist_prefs(&mut self) {
        let cur = self.current_prefs();
        if cur == self.prefs_saved {
            self.prefs_dirty_since = None;
            return;
        }
        match self.prefs_dirty_since {
            None => self.prefs_dirty_since = Some(Instant::now()),
            Some(t) if t.elapsed() > Duration::from_millis(600) => {
                if cur.save().is_ok() {
                    self.prefs_saved = cur;
                }
                self.prefs_dirty_since = None;
            }
            _ => {}
        }
    }

    fn search_options(&self) -> search::SearchOptions {
        search::SearchOptions {
            regex: self.search_regex,
            case_sensitive: self.case_sensitive,
            whole_word: self.search_whole_word,
        }
    }

    /// Pandoc 检测结果缓存（只探一次；设置里可重新检测）。
    fn pandoc_info(&mut self) -> Option<(PathBuf, String)> {
        if self.pandoc_detected.is_none() {
            self.pandoc_detected = Some(pandoc::detect(&self.pandoc_path).map(|exe| {
                let v = pandoc::version(&exe).unwrap_or_default();
                (exe, v)
            }));
        }
        self.pandoc_detected.clone().flatten()
    }

    fn export_pandoc(&mut self, format: &'static pandoc::ExportFormat) {
        self.flush_parse();
        let s = strings(self.lang);
        let Some((exe, _)) = self.pandoc_info() else {
            self.status = s.pandoc_not_found.to_string();
            self.show_settings = true;
            return;
        };
        let tab = &self.tabs[self.active];
        let stem = tab
            .path
            .as_ref()
            .and_then(|p| p.file_stem())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "untitled".into());
        let ext = format.extension.trim_start_matches('.');
        let Some(out) = rfd::FileDialog::new()
            .add_filter(format.label, &[ext])
            .set_file_name(format!("{stem}{}", format.extension))
            .save_file()
        else {
            return;
        };
        let tab = &self.tabs[self.active];
        let title = tab.doc.title();
        let resource_dir = tab
            .path
            .as_ref()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()));
        let lang = if self.lang == Lang::En {
            "en-US"
        } else {
            "zh-CN"
        };
        match pandoc::export(
            &exe,
            &tab.source,
            &out,
            format,
            &pandoc::ExportOptions {
                resource_dir: resource_dir.as_deref(),
                title: title.as_deref(),
                language: Some(lang),
            },
        ) {
            Ok(warnings) => {
                self.status = if warnings.is_empty() {
                    format!("{} {}", s.exported, out.display())
                } else {
                    format!(
                        "{} {}（pandoc: {}）",
                        s.exported,
                        out.display(),
                        warnings.lines().next().unwrap_or("")
                    )
                };
            }
            Err(e) => self.status = format!("Pandoc: {e}"),
        }
    }

    fn export(&mut self, pdf: bool) {
        self.flush_parse();
        let s = strings(self.lang);
        let tab = &self.tabs[self.active];
        let stem = tab
            .path
            .as_ref()
            .and_then(|p| p.file_stem())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "untitled".into());
        let (ext, data): (&str, Vec<u8>) = if pdf {
            ("pdf", pdf::export_pdf(&tab.doc))
        } else {
            ("html", tab.doc.to_html_page().into_bytes())
        };
        if let Some(p) = rfd::FileDialog::new()
            .add_filter(ext.to_uppercase(), &[ext])
            .set_file_name(format!("{stem}.{ext}"))
            .save_file()
        {
            match std::fs::write(&p, data) {
                Ok(()) => self.status = format!("{} {}", s.exported, p.display()),
                Err(e) => self.status = format!("{e}"),
            }
        }
    }
}

fn config_dir() -> PathBuf {
    prefs::config_dir()
}
fn load_recent() -> Vec<PathBuf> {
    std::fs::read_to_string(config_dir().join("recent.txt"))
        .map(|s| {
            s.lines()
                .filter(|l| !l.is_empty())
                .map(PathBuf::from)
                .collect()
        })
        .unwrap_or_default()
}
fn save_recent(recent: &[PathBuf]) {
    let dir = config_dir();
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(
        dir.join("recent.txt"),
        recent
            .iter()
            .map(|p| p.to_string_lossy())
            .collect::<Vec<_>>()
            .join("\n"),
    );
}

// ---------- 行内渲染 ----------
struct InlineStyle {
    size: f32,
    /// 行高倍率（正文用偏好值，标题 1.2）。旧版偏好行高从未作用到文字排版。
    line_height: f32,
    bold: bool,
    italic: bool,
    color: Color32,
    mono: bool,
    strike: bool,
    underline: bool,
    spell_bad: bool,
}
fn inlines_job(
    inlines: &[Inline],
    base: &InlineStyle,
    pal: Palette,
    job: &mut LayoutJob,
    spell: Option<&spell::SpellChecker>,
) {
    for i in inlines {
        match i {
            Inline::Text(t) => match spell {
                // 拼写检查开启：逐词切分，拼错的词加红色下划线（egui 无波浪线）
                Some(checker) => append_spell_checked(job, t, base, checker),
                None => append(job, t, base),
            },
            Inline::Code(c) => {
                let st = InlineStyle {
                    mono: true,
                    color: pal.accent,
                    ..copy_style(base)
                };
                append(job, &format!(" {c} "), &st);
            }
            Inline::Emph(c) => inlines_job(
                c,
                &InlineStyle {
                    italic: true,
                    ..copy_style(base)
                },
                pal,
                job,
                spell,
            ),
            Inline::Strong(c) => inlines_job(
                c,
                &InlineStyle {
                    bold: true,
                    ..copy_style(base)
                },
                pal,
                job,
                spell,
            ),
            Inline::Strike(c) => inlines_job(
                c,
                &InlineStyle {
                    strike: true,
                    ..copy_style(base)
                },
                pal,
                job,
                spell,
            ),
            Inline::Sup(c) => inlines_job(
                c,
                &InlineStyle {
                    size: base.size * 0.75,
                    ..copy_style(base)
                },
                pal,
                job,
                spell,
            ),
            Inline::Sub(c) => inlines_job(
                c,
                &InlineStyle {
                    size: base.size * 0.75,
                    ..copy_style(base)
                },
                pal,
                job,
                spell,
            ),
            Inline::Math(m) => {
                let st = InlineStyle {
                    italic: true,
                    color: pal.accent,
                    ..copy_style(base)
                };
                append(job, &math_pretty(m), &st);
            }
            Inline::FootnoteRef(id) => {
                let st = InlineStyle {
                    size: base.size * 0.75,
                    color: pal.accent,
                    ..copy_style(base)
                };
                append(job, &format!("[{id}]"), &st);
            }
            Inline::Link { children, .. } => inlines_job(
                children,
                &InlineStyle {
                    color: pal.accent,
                    underline: true,
                    ..copy_style(base)
                },
                pal,
                job,
                spell,
            ),
            Inline::Image { alt, .. } => append(job, &format!("▦ {}", inlines_plain(alt)), base),
            Inline::SoftBreak => append(job, " ", base),
            Inline::HardBreak => append(job, "\n", base),
            Inline::Html(_) => {}
        }
    }
}
const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

/// 逐词渲染：保留原空白/标点，拼错的英文词标红下划线。
fn append_spell_checked(
    job: &mut LayoutJob,
    text: &str,
    base: &InlineStyle,
    checker: &spell::SpellChecker,
) {
    let mut start = 0;
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_alphabetic() {
            let wstart = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphabetic() || bytes[i] == b'\'') {
                i += 1;
            }
            if wstart > start {
                append(job, &text[start..wstart], base);
            }
            let word = &text[wstart..i];
            let bad = !checker.is_correct(word.trim_matches('\''));
            let st = InlineStyle {
                spell_bad: bad,
                ..copy_style(base)
            };
            append(job, word, &st);
            start = i;
        } else {
            i += 1;
        }
    }
    if start < text.len() {
        append(job, &text[start..], base);
    }
}

fn copy_style(s: &InlineStyle) -> InlineStyle {
    InlineStyle {
        size: s.size,
        line_height: s.line_height,
        bold: s.bold,
        italic: s.italic,
        color: s.color,
        mono: s.mono,
        strike: s.strike,
        underline: s.underline,
        spell_bad: false,
    }
}
fn append(job: &mut LayoutJob, text: &str, st: &InlineStyle) {
    let family = if st.mono {
        FontFamily::Monospace
    } else {
        FontFamily::Proportional
    };
    job.append(
        text,
        0.0,
        TextFormat {
            font_id: FontId::new(st.size, family),
            line_height: Some(st.size * st.line_height),
            color: st.color,
            italics: st.italic,
            underline: if st.spell_bad {
                egui::Stroke::new(1.2_f32, rgb(220, 50, 50)) // append 无 pal，拼写下划线保留语义红
            } else if st.underline {
                egui::Stroke::new(1.0_f32, st.color)
            } else {
                egui::Stroke::NONE
            },
            strikethrough: if st.strike {
                egui::Stroke::new(1.0_f32, st.color)
            } else {
                egui::Stroke::NONE
            },
            ..Default::default()
        },
    );
    // egui 无粗体字重切换时用描边近似：LayoutJob 不支持，靠字号/颜色区分已足够；
    // 装了 CJK Bold 时在字体族里注册，strong 段落由调用方放大处理。
    let _ = st.bold;
}

/// 给 LayoutJob 的字符区间上背景色（选区/查找高亮）：按区间边界
/// 切分 section，区间内的片段设 background。后写的区间覆盖先写的。
fn apply_job_highlights(job: &mut LayoutJob, ranges: &[(usize, usize, Color32)]) {
    if ranges.is_empty() {
        return;
    }
    let text = job.text.clone();
    let byte_ranges: Vec<(usize, usize, Color32)> = ranges
        .iter()
        .map(|&(a, b, c)| (char_to_byte(&text, a), char_to_byte(&text, b), c))
        .collect();
    let old = std::mem::take(&mut job.sections);
    for sec in old {
        let (s0, s1) = (sec.byte_range.start, sec.byte_range.end);
        let mut points: Vec<usize> = vec![s0, s1];
        for &(a, b, _) in &byte_ranges {
            if a > s0 && a < s1 {
                points.push(a);
            }
            if b > s0 && b < s1 {
                points.push(b);
            }
        }
        points.sort_unstable();
        points.dedup();
        for w in points.windows(2) {
            let (a, b) = (w[0], w[1]);
            if a == b {
                continue;
            }
            let mut format = sec.format.clone();
            for &(ra, rb, color) in &byte_ranges {
                if a >= ra && b <= rb {
                    format.background = color;
                }
            }
            job.sections.push(egui::text::LayoutSection {
                leading_space: if a == s0 { sec.leading_space } else { 0.0 },
                byte_range: a..b,
                format,
            });
        }
    }
}

impl App {
    fn code_colors(&self) -> CodeColors {
        let p = self.pal();
        if p.dark {
            CodeColors {
                plain: p.text,
                keyword: rgb(198, 120, 221),
                string: rgb(152, 195, 121),
                comment: rgb(120, 130, 140),
                number: rgb(209, 154, 102),
                ty: rgb(229, 192, 123),
            }
        } else {
            CodeColors {
                plain: p.text,
                keyword: rgb(215, 58, 73),
                string: rgb(3, 47, 98),
                comment: rgb(106, 115, 125),
                number: rgb(0, 92, 197),
                ty: rgb(111, 66, 193),
            }
        }
    }

    /// 渲染顶层段落/标题：阅读光标块支持点击落光标、拖选、选区/查找
    /// 高亮与光标线，双击返回 true（进块编辑）；其余回退旧点击行为。
    fn render_text_block(
        &mut self,
        ui: &mut egui::Ui,
        mut job: LayoutJob,
        block: &Block,
        top_idx: Option<usize>,
    ) -> bool {
        let pal = self.pal();
        let reading_idx = top_idx.filter(|_| reading::is_reading_block(block));
        if let Some(idx) = reading_idx {
            let mut ranges: Vec<(usize, usize, Color32)> = vec![];
            let mut current_orange: Option<(usize, usize, Color32)> = None;
            // 查找高亮：全部匹配淡黄先铺；当前项橙色最后铺，避免被蓝色选区盖掉
            if self.show_find && !self.find_text.is_empty() {
                let plain = reading::text_inlines(block)
                    .map(inlines_plain)
                    .unwrap_or_default();
                if let Ok(matches) =
                    search::find_all(&plain, &self.find_text, self.search_options())
                {
                    for (b0, b1) in matches {
                        ranges.push((
                            byte_to_char(&plain, b0),
                            byte_to_char(&plain, b1),
                            Color32::from_rgba_unmultiplied(255, 213, 79, 110),
                        ));
                    }
                }
                if let Some((fb, fa, fb2)) = self.find_current_range {
                    if fb == idx {
                        current_orange =
                            Some((fa, fb2, Color32::from_rgba_unmultiplied(255, 145, 0, 215)));
                    }
                }
            }
            // 选区高亮（含跨块起始/中间/末端块）
            if let Some(sel) = self.reading_cursor.and_then(|c| c.selection()) {
                let len = reading::block_char_len(block);
                if let Some((a, b)) = reading::selection_span_for_block(sel, idx, len) {
                    ranges.push((a, b, pal.selection));
                }
            }
            if let Some(r) = current_orange {
                ranges.push(r);
            }
            apply_job_highlights(&mut job, &ranges);
            job.wrap.max_width = ui.available_width();
            let galley = ui.fonts(|f| f.layout_job(job));
            let resp = ui.add(
                egui::Label::new(galley.clone())
                    .selectable(false)
                    .sense(egui::Sense::click_and_drag()),
            );
            self.reading_block_geoms
                .push((idx, resp.rect, galley.clone()));
            // 光标线
            if let Some(cur) = self.reading_cursor {
                if cur.block == idx {
                    let rect = galley
                        .pos_from_cursor(egui::text::CCursor::new(cur.offset))
                        .translate(resp.rect.min.to_vec2());
                    ui.painter().line_segment(
                        [rect.left_top(), rect.left_bottom()],
                        egui::Stroke::new(1.5_f32, pal.accent),
                    );
                }
            }
            if resp.double_clicked() {
                self.reading_drag_active = false;
                return true;
            }
            // 左键按下落在本阅读块时立即以按下点建锚并开启跨块拖选会话；
            // 后续帧的跨块位置更新统一由 update_reading_drag 完成（松开即保留选区）。
            if ui.input(|i| i.pointer.button_pressed(egui::PointerButton::Primary)) {
                if let Some(pos) = resp.interact_pointer_pos() {
                    let offset = galley
                        .cursor_from_pos(pos - resp.rect.min)
                        .index
                        .min(reading::block_char_len(block));
                    self.reading_cursor = Some(reading::ReadingCursor {
                        block: idx,
                        offset,
                        anchor: Some((idx, offset)),
                    });
                    self.reading_drag_active = true;
                }
            }
            false
        } else {
            ui.add(egui::Label::new(job).sense(egui::Sense::click()).wrap())
                .clicked()
        }
    }

    /// 跨块鼠标拖选的帧末更新：用本帧收集的阅读块矩形把指针位置映射到
    /// (块, 字符偏移)，只动活动端、保留按下时锚点；松开左键结束会话并保留选区。
    fn update_reading_drag(&mut self, ui: &egui::Ui, viewport_clip: egui::Rect) {
        if !self.reading_drag_active || self.editing_block.is_some() {
            self.reading_drag_active = false;
            return;
        }
        if !ui.input(|i| i.pointer.primary_down()) {
            self.reading_drag_active = false;
            return;
        }
        let pos = ui.input(|i| i.pointer.interact_pos().or_else(|| i.pointer.latest_pos()));
        let Some(pos) = pos else { return };
        let rows: Vec<(usize, egui::Rect)> = self
            .reading_block_geoms
            .iter()
            .map(|(i, r, _)| (*i, *r))
            .collect();
        let Some((target_idx, y_kind)) = locate_drag_block(&rows, pos.y) else {
            return;
        };
        let Some((_, rect, galley)) = self
            .reading_block_geoms
            .iter()
            .find(|(i, _, _)| *i == target_idx)
        else {
            return;
        };
        let Some(block) = self.tabs[self.active].doc.blocks.get(target_idx) else {
            self.reading_drag_active = false;
            return;
        };
        if !reading::is_reading_block(block) {
            return;
        }
        let len = reading::block_char_len(block);
        let offset = match y_kind {
            DragY::TopEdge => 0,
            DragY::BottomEdge => len,
            DragY::Inside => galley.cursor_from_pos(pos - rect.min).index.min(len),
        };
        if let Some(cur) = &mut self.reading_cursor {
            cur.block = target_idx;
            cur.offset = offset;
        } else {
            self.reading_cursor = Some(reading::ReadingCursor {
                block: target_idx,
                offset,
                anchor: Some((target_idx, offset)),
            });
        }

        // 指针贴近视口上下边缘时平滑滚动（不写 scroll_to_block，避免每帧 Align::TOP 跳屏）
        let edge = 28.0_f32;
        let speed = 14.0_f32;
        let dy = if pos.y < viewport_clip.top() + edge {
            speed
        } else if pos.y > viewport_clip.bottom() - edge {
            -speed
        } else {
            0.0
        };
        if dy != 0.0 {
            ui.scroll_with_delta(egui::vec2(0.0, dy));
            ui.ctx().request_repaint();
        }
    }

    /// 渲染一个块（所见即所得视图）。返回是否被点击（进入块编辑）。
    /// 稳定表格视图 ID：顶层块用块下标（滚动/拖宽时不变），嵌套表用表头内容哈希。
    fn table_view_id(
        &self,
        head: &[Vec<Inline>],
        rows: &[Vec<Vec<Inline>>],
        top_idx: Option<usize>,
    ) -> egui::Id {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.active.hash(&mut h);
        top_idx.hash(&mut h);
        if top_idx.is_none() {
            for c in head {
                inlines_plain(c).hash(&mut h);
            }
            rows.len().hash(&mut h);
        }
        egui::Id::new(("table-view", h.finish()))
    }

    /// 自绘表格 + IDE 风格视图宽度调整：
    /// - 最小列宽防逐字竖排；窄表默认铺满视图；宽表保持自然列宽并表内横滚；
    /// - 拖列分隔线调单列宽（双击自适应），拖右边缘或右下把手按比例调整表总宽；
    /// - 所有宽度仅存内存 `table_widths`，绝不修改 tab.source / dirty / rev；
    /// - galley 与行高按 (rev, 字号, 主题, 量化列宽) 缓存，空闲帧零文本重排。
    #[allow(clippy::too_many_arguments)]
    fn render_table(
        &mut self,
        ui: &mut egui::Ui,
        id: egui::Id,
        head: &[Vec<Inline>],
        aligns: &[Align],
        rows: &[Vec<Vec<Inline>>],
        base: &InlineStyle,
        pal: Palette,
        fs: f32,
    ) -> TableRenderInfo {
        use table_view::{CELL_PAD_X, CELL_PAD_Y};

        let n_cols = table_view::column_count(head.len(), rows.iter().map(|r| r.len()));
        let avail_w = ui.available_width().max(160.0);
        if n_cols == 0 {
            let (rect, _) = ui.allocate_exact_size(egui::Vec2::ZERO, egui::Sense::hover());
            return TableRenderInfo {
                rect,
                widths: Vec::new(),
            };
        }
        let min_w = table_view::min_col_width(fs);
        let fs_bits = fs.to_bits();
        let rev = self.tabs.get(self.active).map(|t| t.rev).unwrap_or(0);

        // 1. 自然宽度缓存（仅在 rev / 字号 / 列数变化时重算纯文本估算）
        let need_nat = match self.table_caches.get(&id) {
            Some(c) => c.rev != rev || c.fs_bits != fs_bits || c.natural.len() != n_cols,
            None => true,
        };
        if need_nat {
            if self.table_caches.len() >= 24 && !self.table_caches.contains_key(&id) {
                self.table_caches.clear();
            }
            let head_txt: Vec<String> = head.iter().map(|c| inlines_plain(c)).collect();
            let row_txt: Vec<Vec<String>> = rows
                .iter()
                .map(|r| r.iter().map(|c| inlines_plain(c)).collect())
                .collect();
            let nat = table_view::natural_widths(&head_txt, &row_txt, fs);
            let entry = self.table_caches.entry(id).or_default();
            entry.rev = rev;
            entry.fs_bits = fs_bits;
            entry.natural = nat;
            entry.laid_out = false;
        }
        let natural = self
            .table_caches
            .get(&id)
            .map(|c| c.natural.clone())
            .unwrap_or_else(|| vec![min_w; n_cols]);

        // 2. 当前宽度（手动视图态优先，否则自动铺满）
        let manual_valid = self
            .table_widths
            .get(&id)
            .map(|w| w.len() == n_cols)
            .unwrap_or(false);
        let mut is_custom = manual_valid;
        let mut widths = if manual_valid {
            self.table_widths[&id].clone()
        } else {
            table_view::initial_widths(&natural, avail_w, fs)
        };
        for w in &mut widths {
            *w = (*w).max(min_w);
        }

        // 自定义后提供轻量操作条（普通自动态不占额外垂直空间）
        if is_custom {
            let mut want_reset = false;
            let mut want_fill = false;
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(if self.lang == Lang::Zh {
                        format!("自定义表格宽度（仅视图，不改文件）· 共 {} 列", n_cols)
                    } else {
                        format!("Custom view width (file unchanged) · {n_cols} cols")
                    })
                    .small()
                    .color(pal.muted),
                );
                if ui
                    .small_button(if self.lang == Lang::Zh {
                        "重置宽度"
                    } else {
                        "Reset"
                    })
                    .clicked()
                {
                    want_reset = true;
                }
                if ui
                    .small_button(if self.lang == Lang::Zh {
                        "铺满视图"
                    } else {
                        "Fit view"
                    })
                    .clicked()
                {
                    want_fill = true;
                }
            });
            if want_reset {
                self.table_widths.remove(&id);
                widths = table_view::initial_widths(&natural, avail_w, fs);
                is_custom = false;
                ui.ctx().request_repaint();
            } else if want_fill {
                let cur: f32 = widths.iter().sum();
                table_view::resize_total(&mut widths, (avail_w - 2.0) - cur, min_w);
                self.table_widths.insert(id, widths.clone());
                ui.ctx().request_repaint();
            }
        }

        let total_w: f32 = widths.iter().sum();
        let table_h_est: f32 = (rows.len() + 1) as f32 * (fs * self.line_height + 2.0 * CELL_PAD_Y);

        // 3. galley 与行高（量化到 1px 列宽缓存；拖动帧只重排一次，静止帧完全复用）
        let widths_q: Vec<u32> = widths.iter().map(|w| w.round().max(1.0) as u32).collect();
        let rebuild = match self.table_caches.get(&id) {
            Some(c) => {
                !c.laid_out
                    || c.l_fs_bits != fs_bits
                    || c.l_theme != self.theme_idx
                    || c.l_row_count != rows.len() + 1
                    || c.l_widths_q != widths_q
            }
            None => true,
        };
        if rebuild {
            let line_h = self.line_height;
            let theme_idx = self.theme_idx;
            let spell_ref = if self.spell_enabled && !self.spell_no_underline {
                Some(&self.spell)
            } else {
                None
            };
            let mut new_galleys: Vec<Option<std::sync::Arc<egui::text::Galley>>> =
                Vec::with_capacity((rows.len() + 1) * n_cols);
            let mut new_heights: Vec<f32> = Vec::with_capacity(rows.len() + 1);
            for r in 0..=rows.len() {
                let mut max_h = 0.0_f32;
                for (c, &col_w) in widths.iter().enumerate().take(n_cols) {
                    let cell: Option<&[Inline]> = if r == 0 {
                        head.get(c).map(|v| v.as_slice())
                    } else {
                        rows.get(r - 1)
                            .and_then(|row| row.get(c))
                            .map(|v| v.as_slice())
                    };
                    if let Some(inls) = cell {
                        let style = if r == 0 {
                            InlineStyle {
                                bold: true,
                                ..copy_style(base)
                            }
                        } else {
                            copy_style(base)
                        };
                        let mut job = LayoutJob::default();
                        inlines_job(inls, &style, pal, &mut job, spell_ref);
                        job.wrap.max_width = (col_w - 2.0 * CELL_PAD_X - 2.0).max(24.0);
                        let g = ui.fonts(|f| f.layout_job(job));
                        max_h = max_h.max(g.size().y);
                        new_galleys.push(Some(g));
                    } else {
                        new_galleys.push(None);
                    }
                }
                let min_h = fs * line_h.max(1.2) + 2.0 * CELL_PAD_Y + 2.0;
                new_heights.push((max_h + 2.0 * CELL_PAD_Y).max(min_h));
            }
            let entry = self.table_caches.entry(id).or_default();
            entry.laid_out = true;
            entry.l_fs_bits = fs_bits;
            entry.l_theme = theme_idx;
            entry.l_row_count = rows.len() + 1;
            entry.l_widths_q = widths_q;
            entry.galleys = new_galleys;
            entry.row_heights = new_heights;
        }
        let (galleys, row_heights) = match self.table_caches.get(&id) {
            Some(c) => (c.galleys.clone(), c.row_heights.clone()),
            None => (
                Vec::new(),
                vec![table_h_est / (rows.len() + 1) as f32; rows.len() + 1],
            ),
        };
        let table_h: f32 = row_heights.iter().sum();

        // 4. 横向滚动 + 自绘 + 交互热区
        let stripe_bg = ui.visuals().faint_bg_color;
        let zh = self.lang == Lang::Zh;
        let total_w_draw = total_w.max(1.0);
        let table_h_draw = table_h.max(1.0);

        let mut col_deltas: Vec<(usize, f32)> = Vec::new();
        let mut fit_col: Option<usize> = None;
        let mut total_dx: f32 = 0.0;
        let mut is_custom_out = is_custom;

        let mut col_starts: Vec<f32> = Vec::with_capacity(n_cols + 1);
        col_starts.push(0.0);
        for &w in &widths {
            let next = col_starts.last().copied().unwrap_or(0.0) + w;
            col_starts.push(next);
        }

        let out = ScrollArea::horizontal()
            .id_salt(("tbl-hscroll", id))
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.set_min_width(total_w_draw);
                let (tbl_rect, _) = ui.allocate_exact_size(
                    egui::vec2(total_w_draw, table_h_draw),
                    egui::Sense::hover(),
                );
                let origin = tbl_rect.min;
                let painter = ui.painter();
                let stroke = egui::Stroke::new(1.0_f32, pal.border);
                let header_h = row_heights.first().copied().unwrap_or(32.0);

                // 行背景
                painter.rect_filled(
                    egui::Rect::from_min_size(origin, egui::vec2(total_w, header_h)),
                    0.0,
                    pal.code_bg,
                );
                let mut y_acc = origin.y + header_h;
                for (ri, &rh) in row_heights.iter().enumerate().skip(1) {
                    if ri % 2 == 0 {
                        painter.rect_filled(
                            egui::Rect::from_min_size(
                                egui::pos2(origin.x, y_acc),
                                egui::vec2(total_w, rh),
                            ),
                            0.0,
                            stripe_bg,
                        );
                    }
                    y_acc += rh;
                }

                // 文字（带列内裁剪防溢出串列，按 aligns 对齐）
                for r in 0..=rows.len() {
                    let row_top = origin.y + row_heights[..r].iter().sum::<f32>();
                    let rh = row_heights.get(r).copied().unwrap_or(header_h);
                    for c in 0..n_cols {
                        let Some(Some(g)) = galleys.get(r * n_cols + c) else {
                            continue;
                        };
                        let inner_left = origin.x + col_starts[c] + CELL_PAD_X;
                        let inner_w = (widths[c] - 2.0 * CELL_PAD_X).max(1.0);
                        let align = aligns.get(c).copied().unwrap_or(Align::None);
                        let dx = match align {
                            Align::Center => ((inner_w - g.size().x) * 0.5).max(0.0),
                            Align::Right => (inner_w - g.size().x).max(0.0),
                            _ => 0.0,
                        };
                        let pos = egui::pos2(inner_left + dx, row_top + CELL_PAD_Y);
                        let clip = egui::Rect::from_min_max(
                            egui::pos2(origin.x + col_starts[c], row_top),
                            egui::pos2(origin.x + col_starts[c + 1], row_top + rh),
                        );
                        painter
                            .with_clip_rect(clip)
                            .galley(pos, g.clone(), pal.text);
                    }
                }

                // 网格线（外框 + 内框）
                for &yoff in row_heights
                    .iter()
                    .scan(0.0_f32, |acc, &h| {
                        *acc += h;
                        Some(*acc)
                    })
                    .collect::<Vec<f32>>()
                    .iter()
                {
                    let y = origin.y + yoff;
                    painter.line_segment(
                        [egui::pos2(origin.x, y), egui::pos2(origin.x + total_w, y)],
                        stroke,
                    );
                }
                for &xoff in &col_starts {
                    let x = origin.x + xoff;
                    painter.line_segment(
                        [egui::pos2(x, origin.y), egui::pos2(x, origin.y + table_h)],
                        stroke,
                    );
                }

                let clip = ui.clip_rect();

                // 列分隔线热区（拖动调本列宽，双击自适应）
                for c in 0..n_cols.saturating_sub(1) {
                    let bx = origin.x + col_starts[c + 1];
                    let raw_hit = egui::Rect::from_min_max(
                        egui::pos2(bx - 4.0, origin.y),
                        egui::pos2(bx + 4.0, origin.y + table_h),
                    );
                    let hit = raw_hit.intersect(clip);
                    if hit.width() <= 0.0 || hit.height() <= 0.0 {
                        continue;
                    }
                    let resp =
                        ui.interact(hit, id.with(("col-sep", c)), egui::Sense::click_and_drag());
                    if resp.double_clicked() {
                        fit_col = Some(c);
                    } else if resp.dragged() {
                        let dx = ui.input(|i| i.pointer.delta().x);
                        if dx.abs() > 0.0 {
                            col_deltas.push((c, dx));
                        }
                    }
                    if resp.hovered() || resp.dragged() {
                        painter.line_segment(
                            [egui::pos2(bx, origin.y), egui::pos2(bx, origin.y + table_h)],
                            egui::Stroke::new(2.0_f32, pal.accent),
                        );
                    }
                    let tip = if zh {
                        "拖动调整列宽（仅视图）· 双击自适应列宽"
                    } else {
                        "Drag to resize column (view only) · Double-click to fit"
                    };
                    resp.on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
                        .on_hover_text(tip);
                }

                // 表格右边缘把手：拖动按比例调整整表总宽
                let right_raw = egui::Rect::from_min_max(
                    egui::pos2(tbl_rect.right() - 3.0, origin.y),
                    egui::pos2(tbl_rect.right() + 5.0, origin.y + table_h),
                );
                let right_hit = right_raw.intersect(clip);
                if right_hit.width() > 0.0 && right_hit.height() > 0.0 {
                    let resp =
                        ui.interact(right_hit, id.with("tbl-right-edge"), egui::Sense::drag());
                    if resp.dragged() {
                        let dx = ui.input(|i| i.pointer.delta().x);
                        if dx.abs() > 0.0 {
                            total_dx += dx;
                        }
                    }
                    if resp.hovered() || resp.dragged() {
                        painter.line_segment(
                            [
                                egui::pos2(tbl_rect.right(), origin.y),
                                egui::pos2(tbl_rect.right(), origin.y + table_h),
                            ],
                            egui::Stroke::new(3.0_f32, pal.accent),
                        );
                    }
                    let tip = if zh {
                        "拖动调整表格总宽（按比例伸缩各列，仅视图不改文件）"
                    } else {
                        "Drag to resize total table width (proportional, view only)"
                    };
                    resp.on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
                        .on_hover_text(tip);
                }

                // 视口右下角把手（宽表右边缘在屏外时也能随时拖总宽）
                let vis_right = clip.right().min(tbl_rect.left() + avail_w);
                if vis_right > tbl_rect.left() + 60.0 {
                    let grip_rect = egui::Rect::from_min_size(
                        egui::pos2(vis_right - 18.0, tbl_rect.bottom() - 18.0),
                        egui::vec2(16.0, 16.0),
                    );
                    let resp = ui.interact(grip_rect, id.with("tbl-grip"), egui::Sense::drag());
                    let bg = if resp.hovered() || resp.dragged() {
                        pal.accent
                    } else {
                        pal.border
                    };
                    let fill = Color32::from_rgba_unmultiplied(
                        pal.panel.r(),
                        pal.panel.g(),
                        pal.panel.b(),
                        235,
                    );
                    painter.rect_filled(grip_rect, 2.0, fill);
                    // 右下斜纹把手
                    for k in 0..3 {
                        let off = 3.0 + k as f32 * 4.0;
                        let p1 = egui::pos2(grip_rect.right() - off, grip_rect.top() + 2.0);
                        let p2 = egui::pos2(grip_rect.left() + 2.0, grip_rect.bottom() - off);
                        painter.line_segment([p1, p2], egui::Stroke::new(1.4_f32, bg));
                    }
                    if resp.dragged() {
                        let dx = ui.input(|i| i.pointer.delta().x);
                        if dx.abs() > 0.0 {
                            total_dx += dx;
                        }
                    }
                    let tip = if zh {
                        "拖动调整表格总宽（仅视图）"
                    } else {
                        "Drag to resize total table width (view only)"
                    };
                    resp.on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
                        .on_hover_text(tip);
                }

                tbl_rect
            });

        let tbl_rect = out.inner;
        if !col_deltas.is_empty() || fit_col.is_some() || total_dx.abs() > 0.0 {
            for (c, dx) in col_deltas {
                table_view::resize_col(&mut widths, c, dx, min_w);
            }
            if let Some(c) = fit_col {
                if let Some(w) = table_view::fit_col_width(&natural, c, min_w) {
                    widths[c] = w;
                }
            }
            if total_dx.abs() > 0.0 {
                table_view::resize_total(&mut widths, total_dx, min_w);
            }
            is_custom_out = true;
            ui.ctx().request_repaint();
        }
        if is_custom_out {
            self.table_widths.insert(id, widths.clone());
        } else {
            self.table_widths.remove(&id);
        }

        TableRenderInfo {
            rect: tbl_rect,
            widths,
        }
    }

    fn render_block(&mut self, ui: &mut egui::Ui, block: &Block, base_dir: Option<&Path>, top_idx: Option<usize>) -> bool {
        let s = strings(self.lang);
        let pal = self.pal();
        let fs = self.font_size;
        let base = InlineStyle {
            size: fs,
            line_height: self.line_height,
            bold: false,
            italic: false,
            color: pal.text,
            mono: false,
            strike: false,
            underline: false,
            spell_bad: false,
        };
        let mut clicked = false;
        match block {
            Block::Heading { level, inlines } => {
                let size = design::heading_size(fs, *level);
                let mut job = LayoutJob::default();
                inlines_job(
                    inlines,
                    &InlineStyle {
                        size,
                        line_height: 1.2,
                        bold: true,
                        color: pal.heading,
                        ..copy_style(&base)
                    },
                    pal,
                    &mut job,
                    if self.spell_enabled && !self.spell_no_underline {
                        Some(&self.spell)
                    } else {
                        None
                    },
                );
                clicked = self.render_text_block(ui, job, block, top_idx);
                if *level <= 2 {
                    ui.separator();
                }
            }
            Block::Paragraph(inlines) => {
                // 段落内图片单独渲染
                let mut job = LayoutJob::default();
                inlines_job(
                    inlines,
                    &base,
                    pal,
                    &mut job,
                    if self.spell_enabled && !self.spell_no_underline {
                        Some(&self.spell)
                    } else {
                        None
                    },
                );
                clicked = self.render_text_block(ui, job, block, top_idx);
                for i in inlines {
                    if let Inline::Image { dest, alt, .. } = i {
                        self.render_image(ui, dest, &inlines_plain(alt), base_dir);
                    }
                }
            }
            Block::CodeBlock { lang, code, .. } => {
                egui::Frame::NONE
                    .fill(pal.code_bg)
                    .corner_radius(design::RADIUS_CARD)
                    .inner_margin(egui::Margin::same(design::SPACE_M as i8))
                    .show(ui, |ui| {
                        if let Some(l) = lang {
                            ui.label(RichText::new(l).small().color(pal.muted));
                        }
                        let job = highlight(
                            code,
                            lang.as_deref(),
                            FontId::new(fs * 0.88, FontFamily::Monospace),
                            self.code_colors(),
                        );
                        if self.show_line_numbers {
                            ui.horizontal_top(|ui| {
                                let nums: String = (1..=code.lines().count().max(1))
                                    .map(|n| n.to_string())
                                    .collect::<Vec<_>>()
                                    .join("\n");
                                ui.label(
                                    RichText::new(nums)
                                        .monospace()
                                        .size(fs * 0.88)
                                        .color(pal.muted),
                                );
                                ui.add(egui::Label::new(job).wrap());
                            });
                        } else {
                            ui.add(egui::Label::new(job).wrap());
                        }
                    });
                clicked = ui
                    .interact(ui.min_rect(), ui.id().with("code"), egui::Sense::click())
                    .clicked();
            }
            Block::MathBlock(m) => {
                egui::Frame::NONE
                    .fill(pal.code_bg)
                    .corner_radius(design::RADIUS_CARD)
                    .inner_margin(egui::Margin::same(design::SPACE_M as i8))
                    .show(ui, |ui| {
                        ui.label(RichText::new(s.math).small().color(pal.muted));
                        ui.vertical_centered(|ui| {
                            ui.label(
                                RichText::new(math_pretty(m))
                                    .size(fs * 1.15)
                                    .italics()
                                    .color(pal.text),
                            );
                        });
                    });
            }
            Block::Diagram { kind, code } => {
                egui::Frame::NONE
                    .fill(pal.code_bg)
                    .corner_radius(design::RADIUS_CARD)
                    .inner_margin(egui::Margin::same(design::SPACE_M as i8))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(format!("{} · {kind}", s.diagram))
                                .small()
                                .color(pal.muted),
                        );
                        // 非 mermaid 直接显示源码；mermaid 画不出时也回退源码
                        if kind != "mermaid" || !draw_mermaid(ui, code, pal, fs) {
                            ui.label(
                                RichText::new(code)
                                    .monospace()
                                    .size(fs * 0.88)
                                    .color(pal.text),
                            );
                        }
                    });
            }
            Block::BlockQuote(inner) => {
                ui.horizontal_top(|ui| {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(4.0, 24.0), egui::Sense::hover());
                    ui.painter().rect_filled(rect, 1.0, pal.accent);
                    ui.vertical(|ui| {
                        for b in inner {
                            self.render_block(ui, b, base_dir, None);
                        }
                    });
                });
            }
            Block::GithubAlert { kind, children } => {
                let color = match kind.as_str() {
                    "WARNING" | "CAUTION" => rgb(210, 153, 34),
                    "IMPORTANT" => rgb(163, 113, 247),
                    "TIP" => rgb(63, 185, 80),
                    _ => pal.accent,
                };
                egui::Frame::NONE
                    .fill(pal.panel)
                    .corner_radius(design::RADIUS_CARD)
                    .stroke(egui::Stroke::new(1.0_f32, color))
                    .inner_margin(egui::Margin::same(design::SPACE_M as i8))
                    .show(ui, |ui| {
                        ui.label(RichText::new(kind).strong().color(color));
                        for b in children {
                            self.render_block(ui, b, base_dir, None);
                        }
                    });
            }
            Block::List {
                ordered,
                start,
                items,
            } => {
                for (i, item) in items.iter().enumerate() {
                    ui.horizontal_top(|ui| {
                        if let Some(checked) = item.checked {
                            let mut c = checked;
                            ui.checkbox(&mut c, "");
                        } else if *ordered {
                            ui.label(
                                RichText::new(format!("{}.", start + i as u64)).color(pal.muted),
                            );
                        } else {
                            ui.label(RichText::new("•").color(pal.muted));
                        }
                        ui.vertical(|ui| {
                            for b in &item.blocks {
                                self.render_block(ui, b, base_dir, None);
                            }
                        });
                    });
                }
            }
            Block::Table {
                head,
                aligns,
                rows,
            } => {
                let tbl_id = self.table_view_id(head, rows, top_idx);
                self.render_table(ui, tbl_id, head, aligns, rows, &base, pal, fs);
            }
            Block::Rule => {
                ui.separator();
            }
            Block::Html(h) => {
                ui.label(RichText::new(h).monospace().small().color(pal.muted));
            }
        }
        clicked
    }

    fn render_image(&mut self, ui: &mut egui::Ui, dest: &str, alt: &str, base_dir: Option<&Path>) {
        let pal = self.pal();
        if dest.starts_with("http://") || dest.starts_with("https://") || dest.starts_with("data:")
        {
            ui.label(RichText::new(format!("▦ {alt} ({dest})")).color(pal.muted));
            return;
        }
        let path = base_dir
            .map(|d| d.join(dest))
            .unwrap_or_else(|| PathBuf::from(dest));
        // key 带文件大小+mtime：图片被外部替换后能重新解码（旧版按路径永久缓存，
        // 连解码失败的 None 也永久缓存，文件补上后仍显示占位）
        let meta = std::fs::metadata(&path).ok();
        let stamp = meta
            .as_ref()
            .map(|m| {
                let mt = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                format!("{}:{mt}", m.len())
            })
            .unwrap_or_default();
        let key = format!("{}|{stamp}", path.to_string_lossy());
        if !self.textures.contains_key(&key) {
            // 解码预算（BUG15）：文件大小/尺寸/像素数/分配上限先查后解，
            // 超大图不整幅进内存；纹理边长封顶 2048（显示宽远小于此）
            const MAX_IMG_FILE: u64 = 64 * 1024 * 1024;
            const MAX_IMG_DIM: u32 = 16_384;
            const MAX_IMG_PIXELS: u64 = 64_000_000;
            let tex = (|| {
                if meta.as_ref().map(|m| m.len()).unwrap_or(u64::MAX) > MAX_IMG_FILE {
                    return None;
                }
                let limits = || {
                    let mut l = image::Limits::default();
                    l.max_image_width = Some(MAX_IMG_DIM);
                    l.max_image_height = Some(MAX_IMG_DIM);
                    l.max_alloc = Some(MAX_IMG_PIXELS * 4 + 16 * 1024 * 1024);
                    l
                };
                let mut probe = image::ImageReader::open(&path).ok()?;
                probe.limits(limits());
                let (w, h) = probe.into_dimensions().ok()?;
                if w as u64 * h as u64 > MAX_IMG_PIXELS {
                    return None;
                }
                let mut reader = image::ImageReader::open(&path).ok()?;
                reader.limits(limits());
                let img = reader.decode().ok()?;
                let img = if img.width() > 2048 || img.height() > 2048 {
                    img.thumbnail(2048, 2048)
                } else {
                    img
                };
                let img = img.to_rgba8();
                let size = [img.width() as usize, img.height() as usize];
                let ci = egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw());
                Some(
                    ui.ctx()
                        .load_texture(&key, ci, egui::TextureOptions::LINEAR),
                )
            })();
            self.textures.insert(key.clone(), tex);
        }
        // LRU 清理（BUG15）：条目数与总像素双上限，旧版 HashMap 只进不出，
        // 长会话翻很多图后纹理内存无界增长
        self.texture_order.retain(|k| k != &key);
        self.texture_order.push_back(key.clone());
        const MAX_TEX_ENTRIES: usize = 64;
        const MAX_TEX_PIXELS: usize = 48_000_000; // RGBA 约 192MB 上限
        loop {
            let pixels: usize = self
                .textures
                .values()
                .flatten()
                .map(|t| {
                    let s = t.size();
                    s[0] * s[1]
                })
                .sum();
            if self.textures.len() <= MAX_TEX_ENTRIES && pixels <= MAX_TEX_PIXELS {
                break;
            }
            let Some(old) = self.texture_order.pop_front() else {
                break;
            };
            if old == key && self.texture_order.is_empty() {
                break;
            }
            self.textures.remove(&old);
        }
        match self.textures.get(&key) {
            Some(Some(tex)) => {
                let max_w = ui.available_width().min(self.max_width);
                let size = tex.size_vec2();
                let scale = (max_w / size.x).min(1.0);
                ui.image((tex.id(), size * scale));
            }
            _ => {
                ui.label(RichText::new(format!("▦ {alt}")).color(pal.muted));
            }
        }
    }
}

/// Mermaid flowchart 基础渲染：解析 A --> B / A[标签] -->|边| B，纵向排布画框+箭头。
/// 非 flowchart 返回 false，调用方回退代码占位。
fn draw_mermaid(ui: &mut egui::Ui, code: &str, pal: Palette, fs: f32) -> bool {
    let mut nodes: Vec<(String, String)> = vec![]; // id, label
    let mut edges: Vec<(String, String, String)> = vec![];
    let mut is_flow = false;
    let node = |nodes: &mut Vec<(String, String)>, tok: &str| -> String {
        let tok = tok.trim().trim_end_matches(';');
        let (id, label) = if let Some(open) = tok.find(['[', '(', '{']) {
            let close = tok[open + 1..]
                .rfind([']', ')', '}'])
                .map(|rel| open + 1 + rel)
                .unwrap_or(tok.len());
            (
                tok[..open].trim().to_string(),
                tok[open + 1..close].trim_matches('"').to_string(),
            )
        } else {
            (tok.to_string(), tok.to_string())
        };
        if !id.is_empty() && !nodes.iter().any(|(n, _)| n == &id) {
            nodes.push((id.clone(), label));
        } else if let Some(n) = nodes.iter_mut().find(|(n, _)| n == &id) {
            if n.1 == n.0 && label != id {
                n.1 = label;
            }
        }
        id
    };
    for line in code.lines() {
        let line = line.trim();
        if line.starts_with("graph") || line.starts_with("flowchart") {
            is_flow = true;
            continue;
        }
        if line.is_empty() || line.starts_with("%%") {
            continue;
        }
        for sep in ["-->", "---", "==>", "-.->"] {
            if let Some(pos) = line.find(sep) {
                let (l, r) = (&line[..pos], &line[pos + sep.len()..]);
                let (edge_label, r) = if let Some(r2) = r.trim().strip_prefix('|') {
                    match r2.find('|') {
                        Some(end) => (r2[..end].to_string(), &r2[end + 1..]),
                        None => (String::new(), r),
                    }
                } else {
                    (String::new(), r)
                };
                let a = node(&mut nodes, l);
                let b = node(&mut nodes, r);
                if !a.is_empty() && !b.is_empty() {
                    edges.push((a, b, edge_label));
                }
                break;
            }
        }
    }
    if !is_flow || nodes.is_empty() {
        return false;
    }
    // 按拓扑层级纵向排：无入边为第 0 层
    let mut level: HashMap<String, usize> = nodes.iter().map(|(id, _)| (id.clone(), 0)).collect();
    for _ in 0..nodes.len() {
        for (a, b, _) in &edges {
            let la = level.get(a).copied().unwrap_or(0);
            let e = level.entry(b.clone()).or_insert(0);
            if *e <= la {
                *e = la + 1;
            }
        }
    }
    let max_level = level.values().max().copied().unwrap_or(0);
    let row_h = fs * 3.2;
    let width = ui.available_width().min(720.0);
    let height = row_h * (max_level as f32 + 1.0) + 16.0;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    let mut centers: HashMap<String, egui::Pos2> = HashMap::new();
    for lv in 0..=max_level {
        let row: Vec<&(String, String)> = nodes.iter().filter(|(id, _)| level[id] == lv).collect();
        for (i, (id, label)) in row.iter().enumerate() {
            let cx = rect.left() + width * (i as f32 + 1.0) / (row.len() as f32 + 1.0);
            let cy = rect.top() + 8.0 + row_h * lv as f32 + row_h / 2.0;
            let bw = (label.chars().count() as f32 * fs * 0.75 + 28.0)
                .min(width / row.len() as f32 - 12.0)
                .max(64.0);
            let box_rect =
                egui::Rect::from_center_size(egui::pos2(cx, cy), egui::vec2(bw, fs * 1.9));
            painter.rect(
                box_rect,
                6.0,
                pal.panel,
                egui::Stroke::new(1.2_f32, pal.accent),
                egui::StrokeKind::Outside,
            );
            painter.text(
                box_rect.center(),
                egui::Align2::CENTER_CENTER,
                label,
                FontId::new(fs * 0.9, FontFamily::Proportional),
                pal.text,
            );
            centers.insert(id.clone(), box_rect.center());
        }
    }
    for (a, b, label) in &edges {
        if let (Some(&pa), Some(&pb)) = (centers.get(a), centers.get(b)) {
            let from = egui::pos2(pa.x, pa.y + fs * 0.95);
            let to = egui::pos2(pb.x, pb.y - fs * 0.95);
            painter.line_segment([from, to], egui::Stroke::new(1.2_f32, pal.muted));
            painter.circle_filled(to, 3.0, pal.muted);
            if !label.is_empty() {
                painter.text(
                    (from + to.to_vec2()) / 2.0,
                    egui::Align2::CENTER_CENTER,
                    label,
                    FontId::new(fs * 0.75, FontFamily::Proportional),
                    pal.muted,
                );
            }
        }
    }
    true
}

// ---------- 文件树 ----------
fn list_dir(path: &Path) -> Vec<PathBuf> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(path)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| {
                    !p.file_name()
                        .map(|n| n.to_string_lossy().starts_with('.'))
                        .unwrap_or(false)
                })
                .collect()
        })
        .unwrap_or_default();
    entries.sort_by_key(|p| {
        (
            !p.is_dir(),
            p.file_name().map(|n| n.to_string_lossy().to_lowercase()),
        )
    });
    entries
}
fn is_markdown(p: &Path) -> bool {
    p.extension()
        .map(|e| {
            ["md", "markdown", "mdown", "txt"]
                .contains(&e.to_string_lossy().to_lowercase().as_str())
        })
        .unwrap_or(false)
}
fn is_symlink(p: &Path) -> bool {
    std::fs::symlink_metadata(p)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
}

const MAX_TREE_DEPTH: usize = 32;

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum TreeDir {
    Expand,
    Symlink,
    TooDeep,
    Cycle,
}

/// 文件树目录可否展开：符号链接目录不跟随（防 a->.. 成环无限递归，BUG14），
/// 另有深度上限与祖先 canonical 去重兜底（bind mount 等）。
#[cfg(test)]
fn tree_dir_action(path: &Path, depth: usize, ancestors: &[PathBuf]) -> TreeDir {
    if is_symlink(path) {
        TreeDir::Symlink
    } else if depth >= MAX_TREE_DEPTH {
        TreeDir::TooDeep
    } else if std::fs::canonicalize(path)
        .map(|c| ancestors.contains(&c))
        .unwrap_or(false)
    {
        TreeDir::Cycle
    } else {
        TreeDir::Expand
    }
}

fn collect_md_files(root: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    let mut visited: HashSet<PathBuf> = HashSet::new();
    collect_md_files_inner(root, out, depth, &mut visited);
}

fn collect_md_files_inner(
    root: &Path,
    out: &mut Vec<PathBuf>,
    depth: usize,
    visited: &mut HashSet<PathBuf>,
) {
    if depth > 6 || out.len() > 2000 {
        return;
    }
    // canonical visited 去重：同一真实目录只扫一次，符号链接环/别名不重复不无限
    if let Ok(canon) = std::fs::canonicalize(root) {
        if !visited.insert(canon) {
            return;
        }
    }
    for p in list_dir(root) {
        if p.is_dir() {
            // 不跟随符号链接目录（根目录是用户显式打开的，不在此列）
            if !is_symlink(&p) {
                collect_md_files_inner(&p, out, depth + 1, visited);
            }
        } else if is_markdown(&p) {
            out.push(p);
        }
    }
}

impl App {
    fn file_tree(
        &mut self,
        ui: &mut egui::Ui,
        pal: Palette,
        dir: &Path,
        depth: usize,
        ancestors: &mut Vec<PathBuf>,
    ) {
        for path in self.list_dir_cached(dir) {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if path.is_dir() {
                let action = self.tree_dir_action_cached(&path, depth, ancestors);
                let expandable = action == TreeDir::Expand;
                let open = expandable && self.expanded.contains(&path);
                let mark = match action {
                    TreeDir::Symlink => " ↗",
                    TreeDir::TooDeep | TreeDir::Cycle => " …",
                    TreeDir::Expand => "",
                };
                let resp = nav_row(
                    ui,
                    pal,
                    false,
                    &format!("{} ▣ {}{}", if open { "▾" } else { "▸" }, name, mark),
                    depth as f32 * design::SPACE_L,
                );
                if resp.clicked() && expandable {
                    if open {
                        self.expanded.remove(&path);
                    } else {
                        self.expanded.insert(path.clone());
                    }
                }
                if open {
                    let canon = self
                        .dir_cache
                        .get(&path)
                        .and_then(|e| e.2.clone())
                        .or_else(|| std::fs::canonicalize(&path).ok());
                    if let Some(canon) = canon {
                        ancestors.push(canon);
                        self.file_tree(ui, pal, &path.clone(), depth + 1, ancestors);
                        ancestors.pop();
                    }
                }
            } else if is_markdown(&path) {
                let is_active = self
                    .tabs
                    .get(self.active)
                    .map(|t| t.path.as_deref() == Some(path.as_path()))
                    .unwrap_or(false);
                let resp = nav_row(
                    ui,
                    pal,
                    is_active,
                    &format!("▤ {name}"),
                    depth as f32 * design::SPACE_L + design::SPACE_L,
                );
                if resp.clicked() {
                    self.open_file(path.clone());
                }
            }
        }
    }

    fn folder_search(&mut self) {
        self.folder_results.clear();
        let (Some(folder), q) = (self.folder.clone(), self.folder_query.clone()) else {
            return;
        };
        if q.is_empty() {
            return;
        }
        // 正则只编译一次（旧版每个文件重编译一遍，BUG19）；不合法时明示
        // 错误而不是静默零结果
        let re = match search::compile(&q, self.search_options()) {
            Ok(re) => re,
            Err(e) => {
                self.status = if self.lang == Lang::Zh {
                    format!("搜索表达式不合法：{e}")
                } else {
                    format!("Invalid search pattern: {e}")
                };
                return;
            }
        };
        let mut files = vec![];
        collect_md_files(&folder, &mut files, 0);
        for f in files {
            // 跳过超大文件；字节走 decode_bytes，GBK 文件也能被搜到（BUG34，
            // 旧版 read_to_string 对 GBK 直接失败、整文件漏检）
            let Ok(meta) = std::fs::metadata(&f) else {
                continue;
            };
            if reader_core::check_input_size(meta.len() as usize).is_err() {
                continue;
            }
            let Ok(bytes) = std::fs::read(&f) else {
                continue;
            };
            let text = reader_core::decode_bytes_cow(&bytes);
            for (i, line) in text.lines().enumerate() {
                if re.is_match(line) {
                    self.folder_results.push((
                        f.clone(),
                        i + 1,
                        line.trim().chars().take(90).collect(),
                    ));
                    if self.folder_results.len() >= 300 {
                        return;
                    }
                }
            }
        }
    }

    /// 进入某块编辑：载入该块 Markdown、请求自动聚焦。
    fn start_block_edit(&mut self, idx: usize) {
        let Some(block) = self.tabs[self.active].doc.blocks.get(idx).cloned() else {
            return;
        };
        let single = Document {
            blocks: vec![block],
            front_matter: None,
            footnotes: vec![],
        };
        self.block_edit_text = trim_trailing_newlines(&single.to_markdown()).to_string();
        self.block_selection = None;
        self.reading_cursor = None;
        self.editing_block = Some(idx);
        self.block_focus_pending = true;
    }

    fn apply_block_edit(&mut self) {
        self.apply_block_edit_advance(false);
    }

    /// 应用块编辑；advance=true（Ctrl+Enter）时自动进入下一块继续改，
    /// 没有下一块则退出编辑。连改多段不摸鼠标。
    fn apply_block_edit_advance(&mut self, advance: bool) {
        let Some(idx) = self.editing_block.take() else {
            return;
        };
        // 以块为单位重组：其余块与脚注经 AST 回导出（脚注保留格式，BUG12），
        // 编辑块用用户输入的 Markdown
        let text = self.block_edit_text.clone();
        let tab = &mut self.tabs[self.active];
        let src = rebuild_source(&tab.doc, idx, &text);
        tab.set_source(src, true);
        if advance && idx + 1 < self.tabs[self.active].doc.blocks.len() {
            self.start_block_edit(idx + 1);
            self.tabs[self.active].scroll_to_block = Some(idx + 1);
        }
    }

    fn undo_active(&mut self) {
        let tab = &mut self.tabs[self.active];
        if let Some(prev) = tab.undo.pop() {
            tab.redo.push(tab.source.clone());
            tab.doc = reader_core::parse(&prev);
            tab.source = prev;
            tab.dirty = true;
            tab.rev += 1;
        }
    }

    fn redo_active(&mut self) {
        let tab = &mut self.tabs[self.active];
        if let Some(next) = tab.redo.pop() {
            tab.undo.push(tab.source.clone());
            tab.doc = reader_core::parse(&next);
            tab.source = next;
            tab.dirty = true;
            tab.rev += 1;
        }
    }

    /// 阅读态结构编辑落盘：换块表 -> 整篇序列化 -> set_source（记撤销）。
    fn apply_reading_blocks(
        &mut self,
        blocks: Vec<Block>,
        cursor: reading::ReadingCursor,
    ) {
        self.flush_parse();
        let tab = &mut self.tabs[self.active];
        let mut doc = tab.doc.clone();
        doc.blocks = blocks;
        let src = doc.to_markdown();
        tab.set_source(src, true);
        self.reading_cursor = Some(cursor);
        self.find_current_range = None;
        self.tabs[self.active].scroll_to_block = Some(cursor.block);
    }

    /// 阅读态选区格式化（Ctrl+B/I/~~）：逐阅读块包选区片段，
    /// 跨块选区每块各包一段。返回是否已处理。
    fn wrap_reading_selection(&mut self, before: &str) -> bool {
        if self.mode != Mode::Wysiwyg || self.editing_block.is_some() || self.read_only {
            return false;
        }
        let Some(cur) = self.reading_cursor else {
            return false;
        };
        let Some(sel) = cur.selection() else {
            return false;
        };
        let kind = match before {
            "**" => reading::WrapKind::Bold,
            "*" => reading::WrapKind::Italic,
            "~~" => reading::WrapKind::Strike,
            _ => return false,
        };
        self.flush_parse();
        let mut blocks = self.tabs[self.active].doc.blocks.clone();
        for i in sel.0 .0..=sel.1 .0.min(blocks.len().saturating_sub(1)) {
            if !reading::is_reading_block(&blocks[i]) {
                continue;
            }
            let len = reading::block_char_len(&blocks[i]);
            let a = if i == sel.0 .0 { sel.0 .1 } else { 0 };
            let b = if i == sel.1 .0 { sel.1 .1 } else { len };
            if a < b {
                blocks[i] = reading::wrap_block_selection(&blocks[i], a, b, kind);
            }
        }
        self.apply_reading_blocks(blocks, cur);
        true
    }

    /// 阅读态键盘：方向键跨块、Shift 扩展选区、Enter 分块、
    /// 块首退格合并（块内退格删字、选区退格删选区）。
    /// 只在阅读光标存在且无编辑框聚焦时消费事件。
    fn handle_reading_keys(&mut self, ctx: &egui::Context, editor_focused: bool) {
        if self.mode != Mode::Wysiwyg
            || self.editing_block.is_some()
            || !editor_focused
            || self.command_open
        {
            return;
        }
        let Some(mut cur) = self.reading_cursor else {
            return;
        };
        // 光标失效（切标签/外部改动后块数变化）直接清掉
        if cur.block >= self.tabs[self.active].doc.blocks.len() {
            self.reading_cursor = None;
            return;
        }
        #[derive(Clone, Copy)]
        enum Act {
            Move(reading::Move, bool),
            Enter,
            Backspace,
        }
        let mut acts: Vec<Act> = vec![];
        ctx.input_mut(|i| {
            i.events.retain(|ev| {
                if let egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } = ev
                {
                    if modifiers.ctrl || modifiers.alt || modifiers.command {
                        return true;
                    }
                    let act = match key {
                        egui::Key::ArrowLeft => {
                            Some(Act::Move(reading::Move::Left, modifiers.shift))
                        }
                        egui::Key::ArrowRight => {
                            Some(Act::Move(reading::Move::Right, modifiers.shift))
                        }
                        egui::Key::ArrowUp => {
                            Some(Act::Move(reading::Move::Up, modifiers.shift))
                        }
                        egui::Key::ArrowDown => {
                            Some(Act::Move(reading::Move::Down, modifiers.shift))
                        }
                        egui::Key::Home => {
                            Some(Act::Move(reading::Move::Home, modifiers.shift))
                        }
                        egui::Key::End => {
                            Some(Act::Move(reading::Move::End, modifiers.shift))
                        }
                        egui::Key::Enter if !modifiers.shift => Some(Act::Enter),
                        egui::Key::Backspace => Some(Act::Backspace),
                        _ => None,
                    };
                    if let Some(a) = act {
                        acts.push(a);
                        return false;
                    }
                }
                true
            });
        });
        for act in acts {
            let blocks = self.tabs[self.active].doc.blocks.clone();
            match act {
                Act::Move(mv, extend) => {
                    cur = reading::move_cursor(&blocks, cur, mv, extend);
                    self.reading_cursor = Some(cur);
                    self.tabs[self.active].scroll_to_block = Some(cur.block);
                }
                Act::Enter => {
                    if self.read_only || self.ime_preedit {
                        continue;
                    }
                    if let Some((new_blocks, new_cur)) = reading::split_block(&blocks, cur) {
                        self.apply_reading_blocks(new_blocks, new_cur);
                        cur = new_cur;
                    }
                }
                Act::Backspace => {
                    if self.read_only || self.ime_preedit {
                        continue;
                    }
                    if let Some(sel) = cur.selection() {
                        // 删选区：逐块切掉选中片段，整块选中变空段落
                        let mut new_blocks = blocks.clone();
                        for i in sel.0 .0..=sel.1 .0.min(new_blocks.len().saturating_sub(1)) {
                            let Some(inlines) = reading::text_inlines(&new_blocks[i]) else {
                                continue;
                            };
                            let len = reading::block_char_len(&new_blocks[i]);
                            let a = if i == sel.0 .0 { sel.0 .1 } else { 0 };
                            let b = if i == sel.1 .0 { sel.1 .1 } else { len };
                            let (left, rest) = reading::split_inlines(inlines, a);
                            let (_, right) = reading::split_inlines(&rest, b - a);
                            let mut kept = left;
                            kept.extend(right);
                            new_blocks[i] = match &new_blocks[i] {
                                Block::Heading { level, .. } => Block::Heading {
                                    level: *level,
                                    inlines: kept,
                                },
                                _ => Block::Paragraph(kept),
                            };
                        }
                        let new_cur = reading::ReadingCursor::new(sel.0 .0, sel.0 .1);
                        self.apply_reading_blocks(new_blocks, new_cur);
                        cur = new_cur;
                    } else if cur.offset == 0 {
                        if let Some((new_blocks, new_cur)) =
                            reading::merge_with_prev(&blocks, cur)
                        {
                            self.apply_reading_blocks(new_blocks, new_cur);
                            cur = new_cur;
                        }
                    } else {
                        // 块内退格删前一字
                        let Some(inlines) = reading::text_inlines(&blocks[cur.block]) else {
                            continue;
                        };
                        let (left, rest) =
                            reading::split_inlines(inlines, cur.offset - 1);
                        let (_, right) = reading::split_inlines(&rest, 1);
                        let mut kept = left;
                        kept.extend(right);
                        let mut new_blocks = blocks.clone();
                        new_blocks[cur.block] = match &new_blocks[cur.block] {
                            Block::Heading { level, .. } => Block::Heading {
                                level: *level,
                                inlines: kept,
                            },
                            _ => Block::Paragraph(kept),
                        };
                        let new_cur =
                            reading::ReadingCursor::new(cur.block, cur.offset - 1);
                        self.apply_reading_blocks(new_blocks, new_cur);
                        cur = new_cur;
                    }
                }
            }
        }
    }

    /// 格式作用于选区：块编辑时包块内选区，源码模式包源码选区；
    /// 无选区在光标处插入标记对；所见即所得未编辑时进源码模式定位文末。
    /// 绝不再往文末追加模板（旧版 wrap_selection 的误改来源）。
    fn wrap_selection(&mut self, before: &str, after: &str) {
        if self.wrap_reading_selection(before) {
            return;
        }
        if self.editing_block.is_some() {
            let (a, b) = self
                .block_selection
                .unwrap_or((self.block_edit_text.chars().count(), self.block_edit_text.chars().count()));
            let (out, na, nb) = wrap_range(&self.block_edit_text, a, b, before, after);
            self.block_edit_text = out;
            self.block_selection = Some((na, nb));
            self.pending_block_cursor = Some((na, nb));
            self.block_focus_pending = true;
        } else if self.mode == Mode::Source {
            self.flush_parse();
            let tab = &mut self.tabs[self.active];
            let end = tab.source.chars().count();
            let (a, b) = self.source_selection.unwrap_or((end, end));
            let (out, na, nb) = wrap_range(&tab.source, a, b, before, after);
            tab.set_source(out, true);
            self.source_selection = Some((na, nb));
            self.pending_source_cursor = Some((na, nb));
        } else {
            // 阅读态没有选区概念：切源码模式并把光标放文末，用户选中再按
            self.mode = Mode::Source;
            let end = self.tabs[self.active].source.chars().count();
            self.pending_source_cursor = Some((end, end));
            self.status = if self.lang == Lang::Zh {
                "已切源码模式：选中文字后 Ctrl+B/I 只包选区".into()
            } else {
                "Source mode: select text, then Ctrl+B/I wraps the selection".into()
            };
        }
    }

    /// 行首前缀（标题/引用/列表）作用于选区覆盖的行。
    fn prefix_selection(&mut self, prefix: &str) {
        if self.editing_block.is_some() {
            let (a, b) = self.block_selection.unwrap_or((0, 0));
            let (out, na, nb) = prefix_lines(&self.block_edit_text, a, b, prefix);
            self.block_edit_text = out;
            self.block_selection = Some((na, nb));
            self.pending_block_cursor = Some((na, nb));
            self.block_focus_pending = true;
        } else if self.mode == Mode::Source {
            self.flush_parse();
            let tab = &mut self.tabs[self.active];
            let (a, b) = self.source_selection.unwrap_or((0, 0));
            let (out, na, nb) = prefix_lines(&tab.source, a, b, prefix);
            tab.set_source(out, true);
            self.source_selection = Some((na, nb));
            self.pending_source_cursor = Some((na, nb));
        } else {
            self.mode = Mode::Source;
            self.status = if self.lang == Lang::Zh {
                "已切源码模式：选中行后可用列表/引用快捷键".into()
            } else {
                "Source mode for line-prefix shortcuts".into()
            };
        }
    }

    /// 在光标处插入文本（块编辑/源码）；阅读态追加文末并切源码定位。
    fn insert_at_cursor(&mut self, text: &str) {
        if self.read_only {
            return;
        }
        if self.editing_block.is_some() {
            let pos = self
                .block_selection
                .map(|(_, b)| b)
                .unwrap_or_else(|| self.block_edit_text.chars().count());
            let byte = char_to_byte(&self.block_edit_text, pos);
            self.block_edit_text.insert_str(byte, text);
            let np = pos + text.chars().count();
            self.block_selection = Some((np, np));
            self.pending_block_cursor = Some((np, np));
            self.block_focus_pending = true;
        } else if self.mode == Mode::Source {
            self.flush_parse();
            let tab = &mut self.tabs[self.active];
            let pos = self
                .source_selection
                .map(|(_, b)| b)
                .unwrap_or_else(|| tab.source.chars().count());
            let byte = char_to_byte(&tab.source, pos);
            let mut src = tab.source.clone();
            src.insert_str(byte, text);
            tab.set_source(src, true);
            let np = pos + text.chars().count();
            self.source_selection = Some((np, np));
            self.pending_source_cursor = Some((np, np));
        } else {
            self.mode = Mode::Source;
            let tab = &mut self.tabs[self.active];
            let src = format!("{}\n\n{text}\n", tab.source.trim_end());
            tab.set_source(src, true);
            let end = self.tabs[self.active].source.chars().count();
            self.pending_source_cursor = Some((end, end));
        }
    }

    /// 复制当前块（块编辑/阅读态复制编辑中或首块）或源码当前行。
    fn duplicate_current(&mut self) {
        if self.read_only {
            return;
        }
        if self.mode == Mode::Source && self.editing_block.is_none() {
            let tab = &self.tabs[self.active];
            let pos = self.source_selection.map(|(a, _)| a).unwrap_or(0);
            let byte = char_to_byte(&tab.source, pos);
            let line_start = tab.source[..byte].rfind('\n').map(|i| i + 1).unwrap_or(0);
            let line_end = tab.source[byte..]
                .find('\n')
                .map(|i| byte + i)
                .unwrap_or(tab.source.len());
            let line = tab.source[line_start..line_end].to_string();
            self.insert_at_cursor(&format!("\n{line}"));
        } else if let Some(idx) = self.editing_block {
            let text = self.block_edit_text.clone();
            self.apply_block_edit();
            let tab = &mut self.tabs[self.active];
            let src = rebuild_source(&tab.doc, idx, &format!("{text}\n\n{text}"));
            tab.set_source(src, true);
        } else {
            self.status = if self.lang == Lang::Zh {
                "先点开一块再 Ctrl+Alt+D 复制".into()
            } else {
                "Open a block first to duplicate".into()
            };
        }
    }

    /// 查找匹配（缓存：标签/rev/查找串/选项不变不重算）。
    fn find_matches(&mut self) -> Vec<(usize, usize)> {
        let opts = self.search_options();
        let tab = &self.tabs[self.active];
        let key = (self.active, tab.rev, self.find_text.clone(), opts);
        if let Some((a, r, t, o, m)) = &self.find_cache {
            if (*a, *r, t.as_str(), *o) == (key.0, key.1, key.2.as_str(), key.3) {
                return m.clone();
            }
        }
        let matches = if self.find_text.is_empty() {
            vec![]
        } else {
            search::find_all(&tab.source, &self.find_text, opts).unwrap_or_default()
        };
        self.find_cache = Some((key.0, key.1, key.2, key.3, matches.clone()));
        matches
    }

    /// 查找跳转：dir=+1 下一个 / -1 上一个，循环。源码模式选区高亮定位；
    /// 阅读态非正则/非全词时按 AST 纯文本匹配落当前项区间并高亮橙色，
    /// 正则/全词或无精确对应项时退回空行估算滚动块。
    fn find_jump(&mut self, dir: i32) {
        let matches = self.find_matches();
        if matches.is_empty() {
            self.find_current = None;
            self.find_current_range = None;
            return;
        }
        let cur = match self.find_current {
            Some(i) if i < matches.len() => {
                (i as i32 + dir).rem_euclid(matches.len() as i32) as usize
            }
            _ if dir < 0 => matches.len() - 1,
            _ => 0,
        };
        self.find_current = Some(cur);
        let (b0, b1) = matches[cur];
        let src = &self.tabs[self.active].source;
        let sel = (byte_to_char(src, b0), byte_to_char(src, b1));
        self.source_selection = Some(sel);
        // 只在源码模式挂起编辑框光标定位，避免阅读态跳转残留到下次切源码时抢焦点
        if self.mode == Mode::Source {
            self.pending_source_cursor = Some(sel);
        } else {
            self.pending_source_cursor = None;
        }
        if self.mode == Mode::Wysiwyg {
            // 非正则/非全词时用 AST 纯文本匹配精确定位到块+字符区间，
            // 阅读态高亮当前项并落光标；正则/全词退回空行估算块。
            let exact = if !self.search_regex && !self.search_whole_word {
                self.tabs[self.active]
                    .doc
                    .search_matches(&self.find_text, self.case_sensitive)
                    .get(cur)
                    .map(|m| {
                        let plain = reader_core::model::block_plain(
                            &self.tabs[self.active].doc.blocks[m.block_index],
                        );
                        (
                            m.block_index,
                            byte_to_char(&plain, m.start),
                            byte_to_char(&plain, m.end),
                        )
                    })
            } else {
                None
            };
            if let Some((blk, a, b)) = exact {
                self.find_current_range = Some((blk, a, b));
                self.reading_cursor = Some(reading::ReadingCursor {
                    block: blk,
                    offset: b,
                    anchor: Some((blk, a)),
                });
                self.tabs[self.active].scroll_to_block = Some(blk);
            } else {
                self.find_current_range = None;
                let approx = src[..b0].matches("\n\n").count();
                let nblocks = self.tabs[self.active].doc.blocks.len();
                if nblocks > 0 {
                    self.tabs[self.active].scroll_to_block =
                        Some(approx.min(nblocks - 1));
                }
            }
        }
    }

    /// 替换当前项（没有当前项先定位第一处），替换后停在下一处。
    fn replace_current(&mut self) {
        if self.find_text.is_empty() {
            return;
        }
        if self.find_current.is_none() {
            self.find_jump(1);
            if self.find_current.is_none() {
                return;
            }
        }
        let idx = self.find_current.unwrap();
        let opts = self.search_options();
        let tab = &mut self.tabs[self.active];
        match search::replace_at(&tab.source, &self.find_text, &self.replace_text, opts, idx) {
            Ok((src, n)) if n > 0 => {
                tab.set_source(src, true);
                self.find_current_range = None;
                // 替换后匹配表已变：当前下标指向原下一处（钳制在 find_jump 处理）
                self.find_current = Some(idx);
                let total = self.find_matches().len();
                if total == 0 {
                    self.find_current = None;
                } else {
                    self.find_current = Some(idx.min(total - 1));
                    let m = self.find_matches()[self.find_current.unwrap()];
                    let src = &self.tabs[self.active].source;
                    let sel = (byte_to_char(src, m.0), byte_to_char(src, m.1));
                    self.source_selection = Some(sel);
                    self.pending_source_cursor = Some(sel);
                }
            }
            Ok(_) => {}
            Err(e) => self.status = e.lines().next().unwrap_or("").to_string(),
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let frame_start = Instant::now();
        self.frames += 1;
        if let Some(path) = self.screenshot_path.clone() {
            if self.frames == 30 {
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
            }
            ctx.input(|i| {
                for ev in &i.events {
                    if let egui::Event::Screenshot { image, .. } = ev {
                        let [w, h] = image.size;
                        let mut buf = Vec::with_capacity(w * h * 4);
                        for px in &image.pixels {
                            buf.extend_from_slice(&px.to_array());
                        }
                        if let Some(img) = image::RgbaImage::from_raw(w as u32, h as u32, buf) {
                            let _ = img.save(&path);
                        }
                        std::process::exit(0);
                    }
                }
            });
            ctx.request_repaint();
        }
        self.poll_watcher(ctx);
        if self.follow_system_theme {
            let dark = ctx.system_theme() == Some(egui::Theme::Dark);
            self.theme_idx = if dark {
                self.dark_theme_idx
            } else {
                self.light_theme_idx
            };
        }
        self.persist_prefs();
        let pal = self.pal();
        let s = strings(self.lang);
        // 主题 + Fluent 2 设计 token（间距/字阶/控件/状态，见 design.rs）
        design::apply(ctx, pal);
        // DPI：尊重系统缩放（125/150/200%），不再每帧写死 1.0。
        // eframe/winit 按显示器 scale factor 给 pixels_per_point
        // （egui-winit: zoom_factor(默认1.0) * window.scale_factor()）。

        // 退出保护：有 dirty 标签时拦截窗口关闭，弹保存/不保存/取消（BUG05）
        if ctx.input(|i| i.viewport().close_requested())
            && quit_action(self.tabs.iter().any(|t| t.dirty), self.quit_confirmed)
                == QuitAction::Confirm
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.pending_quit = true;
        }

        // IME 组字状态：preedit 非空 = 拼音选字中。
        // 本帧刚取消组字（was && !now）时 Esc 视为取消拼音，不取消整块编辑。
        let ime_was_preedit = self.ime_preedit;
        ctx.input(|i| {
            for ev in &i.events {
                if let egui::Event::Ime(ime) = ev {
                    self.ime_preedit = matches!(ime, egui::ImeEvent::Preedit(t) if !t.is_empty());
                }
            }
        });
        let ime_just_ended = ime_was_preedit && !self.ime_preedit;

        // 自动保存：所有标签（旧版只存 active，后台标签改动永不落盘，BUG16）；
        // 逐个走 save_tab 的磁盘冲突检查，changed_on_disk 时绝不覆盖（BUG03）
        if self.auto_save && !self.ime_preedit && self.last_autosave.elapsed() > Duration::from_secs(5) {
            self.last_autosave = Instant::now();
            for idx in 0..self.tabs.len() {
                let t = &self.tabs[idx];
                if t.dirty && !t.changed_on_disk && t.path.is_some() {
                    self.save_tab(idx, true);
                }
            }
        }

        // 拖文件打开：.md 直接开标签，文件夹作工作区打开
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        let mut rejected = 0usize;
        for path in dropped {
            if !drop_acceptable(&path) {
                rejected += 1;
            } else if path.is_dir() {
                self.open_folder(path);
            } else {
                self.open_file(path);
            }
        }
        if rejected > 0 {
            self.status = if self.lang == Lang::Zh {
                format!("已忽略 {rejected} 个非 Markdown 文件（仅 .md/.markdown/.txt）")
            } else {
                format!("Ignored {rejected} non-Markdown file(s)")
            };
        }
        // 悬停提示只在有可接受文件时显示（路径未知时保守显示）
        let hover_ok = ctx.input(|i| {
            i.raw.hovered_files.iter().any(|f| match &f.path {
                Some(p) => drop_acceptable(p),
                None => true,
            })
        });
        if hover_ok {
            let painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::new("drop-hint"),
            ));
            let rect = ctx.screen_rect();
            painter.rect_stroke(
                rect.shrink(8.0),
                12.0,
                egui::Stroke::new(2.0_f32, pal.accent),
                egui::StrokeKind::Inside,
            );
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                if self.lang == Lang::Zh {
                    "松开打开文件"
                } else {
                    "Drop to open"
                },
                FontId::proportional(28.0),
                pal.accent,
            );
        }

        // 防抖：源码解析（停顿 200ms）、文件夹搜索（停顿 300ms）
        if let Some(t) = self.pending_parse_since {
            if t.elapsed() > Duration::from_millis(200) {
                self.flush_parse();
            } else {
                ctx.request_repaint_after(Duration::from_millis(210));
            }
        }
        if let Some(t) = self.folder_search_pending_since {
            if t.elapsed() > Duration::from_millis(300) {
                self.folder_search_pending_since = None;
                self.folder_search();
            } else {
                ctx.request_repaint_after(Duration::from_millis(310));
            }
        }

        // 快捷键：修饰键精确匹配（见 key_action）；输入框聚焦时只放行
        // 全局类（保存/查找/命令面板等），Ctrl+N/T/W/B 等不穿透查找框。
        // 源码/块编辑框聚焦时编辑类快捷键正常工作，撤销交给编辑框内部。
        let focused = ctx.memory(|m| m.focused());
        let editor_focused = focused.is_none()
            || focused == Some(egui::Id::new("source-editor"))
            || focused == Some(egui::Id::new("block-editor"));
        let mut actions: Vec<KeyAction> = vec![];
        let mut esc_pressed = false;
        ctx.input_mut(|i| {
            i.events.retain(|ev| {
                if let egui::Event::Key {
                    key,
                    pressed: true,
                    repeat: false,
                    modifiers,
                    ..
                } = ev
                {
                    if *key == egui::Key::Escape
                        && !self.ime_preedit
                        && !ime_just_ended
                        && !modifiers.ctrl
                        && !modifiers.shift
                        && !modifiers.alt
                        && (self.editing_block.is_some() && editor_focused
                            || self.show_find
                            || self.command_open)
                    {
                        esc_pressed = true;
                        return false; // 消费掉，不让编辑框/窗口再处理
                    }
                    let ctrl = modifiers.ctrl || modifiers.command;
                    if let Some(a) = key_action(ctrl, modifiers.shift, modifiers.alt, *key) {
                        let global = matches!(
                            a,
                            KeyAction::Save
                                | KeyAction::SaveAs
                                | KeyAction::Find
                                | KeyAction::Replace
                                | KeyAction::FindInFolder
                                | KeyAction::CommandPalette
                                | KeyAction::Preferences
                        );
                        // 撤销/重做在编辑框聚焦时留给编辑框内部，不消费
                        let editor_undo = matches!(a, KeyAction::Undo | KeyAction::Redo)
                            && focused.is_some();
                        if (global || editor_focused) && !editor_undo {
                            actions.push(a);
                            return false; // 已处理：不让 TextEdit 再插换行/移焦点
                        }
                    }
                }
                true
            });
        });
        if esc_pressed {
            if self.editing_block.is_some() && editor_focused {
                self.editing_block = None; // Esc 取消块编辑
            } else if self.show_find {
                self.show_find = false;
                self.find_current_range = None;
            } else if self.command_open {
                self.command_open = false;
            }
        }
        self.handle_reading_keys(ctx, editor_focused);
        for action in actions {
            use KeyAction::*;
            // 全局类：任何焦点下都生效
            let global = matches!(
                action,
                Save | SaveAs | Find | Replace | FindInFolder | CommandPalette | Preferences
            );
            if !global && !editor_focused {
                continue;
            }
            match action {
                Save => {
                    self.flush_parse();
                    self.save_active();
                }
                SaveAs => {
                    self.flush_parse();
                    self.save_as_active();
                }
                OpenFile => {
                    if let Some(p) = rfd::FileDialog::new()
                        .add_filter("Markdown", &["md", "markdown", "txt"])
                        .pick_file()
                    {
                        self.open_file(p);
                    }
                }
                OpenFolder => {
                    if let Some(p) = rfd::FileDialog::new().pick_folder() {
                        self.open_folder(p);
                    }
                }
                NewTab => {
                    self.tabs.push(Tab::new(None, String::new()));
                    self.active = self.tabs.len() - 1;
                    self.editing_block = None;
                }
                NewWindow => {
                    // 原版 Ctrl+N=新窗口：起新进程；失败退回新标签并明示
                    let spawned = std::env::current_exe()
                        .and_then(|exe| std::process::Command::new(exe).spawn());
                    if spawned.is_err() {
                        self.tabs.push(Tab::new(None, String::new()));
                        self.active = self.tabs.len() - 1;
                        self.status = if self.lang == Lang::Zh {
                            "新窗口启动失败，已开新标签".into()
                        } else {
                            "New window failed; opened a tab".into()
                        };
                    }
                }
                CloseTab => self.request_close(self.active),
                NextTab => {
                    if !self.tabs.is_empty() {
                        self.active = (self.active + 1) % self.tabs.len();
                        self.editing_block = None;
                    }
                }
                PrevTab => {
                    if !self.tabs.is_empty() {
                        self.active = (self.active + self.tabs.len() - 1) % self.tabs.len();
                        self.editing_block = None;
                    }
                }
                ToggleSource => {
                    self.flush_parse();
                    self.mode = if self.mode == Mode::Source {
                        Mode::Wysiwyg
                    } else {
                        Mode::Source
                    };
                    self.editing_block = None;
                }
                ToggleSidebar => self.show_sidebar = !self.show_sidebar,
                ToggleToc => {
                    if self.show_sidebar && self.side_tab == SideTab::Toc {
                        self.show_sidebar = false;
                    } else {
                        self.show_sidebar = true;
                        self.side_tab = SideTab::Toc;
                    }
                }
                Bold => self.wrap_selection("**", "**"),
                Italic => self.wrap_selection("*", "*"),
                Underline => self.wrap_selection("<u>", "</u>"),
                InlineCode => self.wrap_selection("`", "`"),
                BulletList => self.prefix_selection("- "),
                OrderedList => self.prefix_selection("1. "),
                QuoteBlock => self.prefix_selection("> "),
                CodeFence => self.wrap_selection("```\n", "\n```"),
                Undo => {
                    // 编辑框聚焦时撤销归编辑框内部（egui TextEdit），不双轨
                    if focused.is_none() {
                        self.undo_active();
                    }
                }
                Redo => {
                    if focused.is_none() {
                        self.redo_active();
                    }
                }
                Find | Replace => {
                    self.show_find = true;
                    self.find_focus_pending = true;
                }
                FindInFolder => {
                    self.show_sidebar = true;
                    self.side_tab = SideTab::Search;
                }
                FindNext | FindPrev => {
                    // F3 不依赖查找栏：有查找串直接跳并报当前/总数，
                    // 没有查找串才打开查找栏让用户输入
                    if self.find_text.is_empty() {
                        self.show_find = true;
                        self.find_focus_pending = true;
                    } else {
                        self.find_jump(if action == FindNext { 1 } else { -1 });
                        let total = self.find_matches().len();
                        let cur = self.find_current.map(|i| i + 1).unwrap_or(0);
                        self.status = format!("{cur}/{total}");
                    }
                }
                CommandPalette => {
                    self.command_open = !self.command_open;
                    if self.command_open {
                        self.command_files_stale = true;
                    }
                }
                Preferences => self.show_settings = true,
                Quit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                Typewriter => self.typewriter = !self.typewriter,
                FocusMode => self.focus_mode = !self.focus_mode,
                ExportPdf => self.export(true),
                Duplicate => self.duplicate_current(),
                MathBlock => self.insert_at_cursor("$$\n\n$$"),
                HtmlBlock => self.insert_at_cursor("<!-- html -->"),
                TaskList => self.prefix_selection("- [ ] "),
                LooseList => self.insert_at_cursor("\n\n- "),
                FrontMatter => {
                    if self.tabs[self.active].doc.front_matter.is_none() {
                        self.flush_parse();
                        let tab = &mut self.tabs[self.active];
                        let src = format!("---\ntitle: \n---\n\n{}", tab.source);
                        tab.set_source(src, true);
                    }
                }
                ReadOnly => {
                    self.read_only = !self.read_only;
                    if self.read_only {
                        self.editing_block = None;
                    }
                    self.status = if self.lang == Lang::Zh {
                        if self.read_only { "只读模式".into() } else { "可编辑".into() }
                    } else if self.read_only {
                        "Read-only".into()
                    } else {
                        "Editable".into()
                    };
                }
                CreateParagraph => self.insert_at_cursor("\n\n"),
                DeleteParagraph => {
                    if let Some(idx) = self.editing_block.take() {
                        let tab = &mut self.tabs[self.active];
                        let src = rebuild_source(&tab.doc, idx, "");
                        tab.set_source(src, true);
                    }
                }
                Table => self
                    .insert_at_cursor("| 列1 | 列2 |\n| --- | --- |\n|  |  |"),
                HorizontalLine => self.insert_at_cursor("\n---\n"),
                Highlight => self.wrap_selection("==", "=="),
                InlineMath => self.wrap_selection("$", "$"),
                Strike => self.wrap_selection("~~", "~~"),
                Hyperlink => self.wrap_selection("[", "](url)"),
                Image => self.wrap_selection("![", "](url)"),
                Fullscreen => {
                    let fs = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fs));
                }
                Minimize => ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true)),
                SwitchTab(n) => {
                    if (n as usize) < self.tabs.len() {
                        self.active = n as usize;
                        self.editing_block = None;
                    }
                }
                BlockApplyNext => {
                    if self.editing_block.is_some() && !self.ime_preedit {
                        self.apply_block_edit_advance(true);
                    }
                }
            }
        }

        // 顶栏菜单
        egui::TopBottomPanel::top("menu")
            .frame(panel_frame(pal, 12, 4))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.menu_button(s.file, |ui| {
                        if ui.button(s.new_tab).clicked() {
                            self.tabs.push(Tab::new(None, String::new()));
                            self.active = self.tabs.len() - 1;
                            ui.close();
                        }
                        if ui.button(s.open_file).clicked() {
                            if let Some(p) = rfd::FileDialog::new()
                                .add_filter("Markdown", &["md", "markdown", "txt"])
                                .pick_file()
                            {
                                self.open_file(p);
                            }
                            ui.close();
                        }
                        if ui.button(s.open_folder).clicked() {
                            if let Some(p) = rfd::FileDialog::new().pick_folder() {
                                self.open_folder(p);
                            }
                            ui.close();
                        }
                        ui.separator();
                        if ui.button(s.save).clicked() {
                            self.save_active();
                            ui.close();
                        }
                        if ui.button(s.save_as).clicked() {
                            // 先选路径、成功才换 path；取消不丢原路径（BUG04）
                            self.save_as_active();
                            ui.close();
                        }
                        ui.separator();
                        if ui.button(s.export_html).clicked() {
                            self.export(false);
                            ui.close();
                        }
                        if ui.button(s.export_pdf).clicked() {
                            self.export(true);
                            ui.close();
                        }
                        if self.show_pandoc {
                            ui.menu_button(s.pandoc_convert, |ui| match self.pandoc_info() {
                                Some((_, version)) => {
                                    ui.label(RichText::new(version).small().color(pal.muted));
                                    ui.separator();
                                    for f in pandoc::FORMATS {
                                        if ui.button(f.label).clicked() {
                                            self.export_pandoc(f);
                                            ui.close();
                                        }
                                    }
                                }
                                None => {
                                    ui.label(s.pandoc_not_found);
                                    if ui.button(s.preferences).clicked() {
                                        self.show_settings = true;
                                        ui.close();
                                    }
                                }
                            });
                        }
                        if ui.button("WebView 真渲染编辑（KaTeX/Mermaid）").clicked() {
                            let tab = &self.tabs[self.active];
                            let title = tab.doc.title().unwrap_or_else(|| "untitled".into());
                            match web::open_editor(&tab.doc, &title) {
                                Ok(p) => self.status = format!("WebView 页面 {}", p.display()),
                                Err(e) => self.status = format!("{e}"),
                            }
                            ui.close();
                        }
                        ui.separator();
                        if ui.button(s.preferences).clicked() {
                            self.show_settings = true;
                            ui.close();
                        }
                        if !self.recent.is_empty() {
                            ui.separator();
                            ui.label(s.recent);
                            for p in self.recent.clone() {
                                if ui
                                    .button(
                                        p.file_name()
                                            .map(|n| n.to_string_lossy().into_owned())
                                            .unwrap_or_default(),
                                    )
                                    .clicked()
                                {
                                    self.open_file(p);
                                    ui.close();
                                }
                            }
                        }
                    });
                    ui.menu_button(s.edit, |ui| {
                        if ui.button(s.undo).clicked() {
                            self.undo_active();
                            ui.close();
                        }
                        if ui.button(s.redo).clicked() {
                            self.redo_active();
                            ui.close();
                        }
                        ui.separator();
                        if ui.button(s.spell_panel).clicked() {
                            self.show_spell_panel = true;
                            ui.close();
                        }
                        if ui.button(s.find).clicked() {
                            self.show_find = true;
                            ui.close();
                        }
                        if ui.button(s.find_in_folder).clicked() {
                            self.show_sidebar = true;
                            self.side_tab = SideTab::Search;
                            ui.close();
                        }
                    });
                    ui.menu_button(s.format, |ui| {
                        if ui.button(s.bold).clicked() {
                            self.wrap_selection("**", "**");
                            ui.close();
                        }
                        if ui.button(s.italic).clicked() {
                            self.wrap_selection("*", "*");
                            ui.close();
                        }
                        if ui.button(s.strike).clicked() {
                            self.wrap_selection("~~", "~~");
                            ui.close();
                        }
                        if ui.button(s.inline_code).clicked() {
                            self.wrap_selection("`", "`");
                            ui.close();
                        }
                        if ui.button(s.heading).clicked() {
                            self.prefix_selection("## ");
                            ui.close();
                        }
                        if ui.button(s.quote).clicked() {
                            self.prefix_selection("> ");
                            ui.close();
                        }
                    });
                    ui.menu_button(s.view, |ui| {
                        ui.checkbox(&mut self.show_sidebar, s.sidebar);
                        let mut src = self.mode == Mode::Source;
                        if ui.checkbox(&mut src, s.source_mode).changed() {
                            self.flush_parse();
                            self.mode = if src { Mode::Source } else { Mode::Wysiwyg };
                        }
                        ui.checkbox(&mut self.typewriter, s.typewriter);
                        ui.checkbox(&mut self.focus_mode, s.focus);
                        if ui.button(s.zoom_in).clicked() {
                            self.font_size = (self.font_size + 1.0).min(28.0);
                        }
                        if ui.button(s.zoom_out).clicked() {
                            self.font_size = (self.font_size - 1.0).max(11.0);
                        }
                    });
                    ui.menu_button(s.theme, |ui| {
                        ScrollArea::vertical().max_height(460.0).show(ui, |ui| {
                            for dark in [false, true] {
                                section_label(ui, pal, if dark { s.dark } else { s.light });
                                for (i, t) in
                                    THEMES.iter().enumerate().filter(|(_, t)| t.dark == dark)
                                {
                                    if nav_row(ui, pal, self.theme_idx == i, t.name, 0.0).clicked() {
                                        self.theme_idx = i;
                                        self.follow_system_theme = false;
                                        if dark {
                                            self.dark_theme_idx = i;
                                        } else {
                                            self.light_theme_idx = i;
                                        }
                                        ui.close();
                                    }
                                }
                            }
                        });
                    });
                    ui.separator();
                    ui.label(RichText::new("MarkText Reader").strong().color(pal.accent));
                    if !self.status.is_empty() {
                        ui.label(RichText::new(&self.status).small().color(pal.muted));
                    }
                });
                // 标签栏（与菜单行拉开 4px，亲密性分组）
                ui.add_space(design::SPACE_XS);
                ui.horizontal(|ui| {
                    let mut close: Option<usize> = None;
                    for i in 0..self.tabs.len() {
                        let title = self.tabs[i].title(s.untitled);
                        let label = if self.tabs[i].dirty {
                            format!("● {title}")
                        } else {
                            title
                        };
                        let tab_btn = egui::Button::selectable(self.active == i, label)
                            .corner_radius(design::RADIUS_CONTROL)
                            .min_size(egui::vec2(0.0, design::TAB_HEIGHT));
                        if ui.add(tab_btn).clicked() {
                            self.active = i;
                            self.editing_block = None;
                        }
                        let close_btn = egui::Button::new("✕")
                            .frame_when_inactive(false)
                            .corner_radius(design::RADIUS_CONTROL)
                            .min_size(egui::vec2(24.0, design::TAB_HEIGHT));
                        if ui.add(close_btn).on_hover_text(s.close_tab).clicked() {
                            close = Some(i);
                        }
                    }
                    let plus = egui::Button::new("+")
                        .frame_when_inactive(false)
                        .corner_radius(design::RADIUS_CONTROL)
                        .min_size(egui::vec2(32.0, design::TAB_HEIGHT));
                    if ui.add(plus).clicked() {
                        self.tabs.push(Tab::new(None, String::new()));
                        self.active = self.tabs.len() - 1;
                    }
                    if let Some(i) = close {
                        // dirty 标签先确认保存/不保存/取消，不直接丢弃（BUG05）
                        self.request_close(i);
                    }
                });
            });

        // 状态栏：字数统计（原版 menu.counter）
        egui::TopBottomPanel::bottom("status")
            .frame(panel_frame(pal, 12, 4))
            .show(ctx, |ui| {
                // 统计缓存：rev 不变不每帧全文字数/字符数
                let (words, chars, paras) = {
                    let tab = &self.tabs[self.active];
                    match self.stats_cache {
                        Some((a, r, w, c, p)) if a == self.active && r == tab.rev => (w, c, p),
                        _ => {
                            let v = (
                                tab.doc.word_count(),
                                tab.source.chars().filter(|c| !c.is_whitespace()).count(),
                                tab.doc.blocks.len(),
                            );
                            self.stats_cache =
                                Some((self.active, tab.rev, v.0, v.1, v.2));
                            v
                        }
                    }
                };
                let tab = &self.tabs[self.active];
                ui.horizontal(|ui| {
                    for (k, v) in [(s.words, words), (s.characters, chars), (s.paragraphs, paras)] {
                        ui.label(RichText::new(k).small().color(pal.muted));
                        ui.label(RichText::new(v.to_string()).small().strong());
                        ui.separator();
                    }
                    pill(
                        ui,
                        pal,
                        if self.mode == Mode::Source {
                            s.source_mode
                        } else {
                            s.reading
                        },
                    );
                    if self.spell_enabled {
                        // rev 作缓存键，不每帧全文哈希
                        let key = (self.active, tab.rev);
                        if self.spell_cache.as_ref().map(|(h, _)| *h) != Some(key) {
                            let found = self.spell.check_text(&tab.source);
                            self.spell_cache = Some((key, found));
                        }
                        let bad: usize = self
                            .spell_cache
                            .as_ref()
                            .unwrap()
                            .1
                            .iter()
                            .map(|(_, n)| n)
                            .sum();
                        ui.separator();
                        let label = format!("{}: {bad}", s.spell_panel);
                        if ui
                            .selectable_label(
                                false,
                                RichText::new(label).color(if bad > 0 {
                                    design::danger(pal)
                                } else {
                                    pal.muted
                                }),
                            )
                            .clicked()
                        {
                            self.show_spell_panel = true;
                        }
                    }
                    ui.separator();
                    ui.label(
                        RichText::new(format!("{:.1}ms", self.frame_ms))
                            .small()
                            .color(pal.muted),
                    );
                    ui.label(RichText::new(s.click_to_edit).small().color(pal.muted));
                    if let Some(p) = &tab.path {
                        ui.separator();
                        ui.label(RichText::new(p.to_string_lossy()).small().color(pal.muted));
                    }
                });
            });

        // 磁盘变更提示
        if self.tabs[self.active].changed_on_disk {
            let name = self.tabs[self.active].title(s.untitled);
            egui::Window::new(&name)
                .id(egui::Id::new(("disk_conflict", self.active)))
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.label(format!("“{name}” {}", s.changed_on_disk));
                    ui.horizontal(|ui| {
                        if ui.button(s.reload).clicked() {
                            let tab = &mut self.tabs[self.active];
                            if let Some(p) = tab.path.clone() {
                                // BUG13：与打开文件同一 decode_bytes 入口，GBK/UTF-16 也能重载；
                                // disk_hash 记原始字节哈希，与保存前冲突检查同口径
                                let reloaded = std::fs::metadata(&p)
                                    .ok()
                                    .filter(|m| {
                                        reader_core::check_input_size(m.len() as usize).is_ok()
                                    })
                                    .and_then(|_| std::fs::read(&p).ok());
                                if let Some(bytes) = reloaded {
                                    let src = reader_core::decode_bytes(&bytes);
                                    tab.doc = reader_core::parse(&src);
                                    tab.disk_hash = Some(content_hash(&bytes));
                                    tab.source = src;
                                    tab.dirty = false;
                                    tab.disk_mtime =
                                        std::fs::metadata(&p).ok().and_then(|m| m.modified().ok());
                                    tab.changed_on_disk = false;
                                }
                                // 读不到（已被删）则保留提示，用户可选保留我的后手动保存重建
                            }
                        }
                        if ui.button(s.keep_mine).clicked() {
                            // 确认当前磁盘版本为已知，之后保存才是知情覆盖（BUG03）
                            acknowledge_disk(&mut self.tabs[self.active]);
                        }
                    });
                });
        }

        // 关闭 dirty 标签确认：保存 / 不保存 / 取消（BUG05）
        if let Some(idx) = self.pending_close {
            if idx >= self.tabs.len() {
                self.pending_close = None;
            } else {
                let zh = self.lang == Lang::Zh;
                let name = self.tabs[idx].title(s.untitled);
                #[derive(PartialEq)]
                enum Act {
                    None,
                    Save,
                    Discard,
                    Cancel,
                }
                let mut act = Act::None;
                egui::Window::new(if zh {
                    "未保存的更改"
                } else {
                    "Unsaved changes"
                })
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(if zh {
                        format!("“{name}”有未保存的更改，关闭前保存吗？")
                    } else {
                        format!("“{name}” has unsaved changes. Save before closing?")
                    });
                    ui.horizontal(|ui| {
                        if ui.button(s.save).clicked() {
                            act = Act::Save;
                        }
                        if ui
                            .button(if zh { "不保存" } else { "Don't Save" })
                            .clicked()
                        {
                            act = Act::Discard;
                        }
                        if ui.button(s.cancel).clicked() {
                            act = Act::Cancel;
                        }
                    });
                });
                match act {
                    Act::Save => {
                        self.pending_close = None;
                        if self.save_tab(idx, false) {
                            self.close_tab_now(idx);
                        } else {
                            // 保存取消/冲突：不关闭，切到该标签处理
                            self.active = idx;
                        }
                    }
                    Act::Discard => {
                        self.pending_close = None;
                        self.close_tab_now(idx);
                    }
                    Act::Cancel => self.pending_close = None,
                    Act::None => {}
                }
            }
        }

        // 退出保护确认：保存全部 / 不保存退出 / 取消（BUG05）
        if self.pending_quit {
            let zh = self.lang == Lang::Zh;
            let dirty_names: Vec<String> = self
                .tabs
                .iter()
                .filter(|t| t.dirty)
                .map(|t| t.title(s.untitled))
                .collect();
            #[derive(PartialEq)]
            enum QAct {
                None,
                SaveAll,
                Discard,
                Cancel,
            }
            let mut act = QAct::None;
            egui::Window::new(if zh {
                "未保存的更改"
            } else {
                "Unsaved changes"
            })
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(if zh {
                    format!("以下文件有未保存的更改：{}", dirty_names.join("、"))
                } else {
                    format!("Unsaved changes in: {}", dirty_names.join(", "))
                });
                ui.horizontal(|ui| {
                    if ui
                        .button(if zh {
                            "保存全部并退出"
                        } else {
                            "Save All & Quit"
                        })
                        .clicked()
                    {
                        act = QAct::SaveAll;
                    }
                    if ui
                        .button(if zh {
                            "不保存退出"
                        } else {
                            "Quit Without Saving"
                        })
                        .clicked()
                    {
                        act = QAct::Discard;
                    }
                    if ui.button(s.cancel).clicked() {
                        act = QAct::Cancel;
                    }
                });
            });
            match act {
                QAct::SaveAll => {
                    self.pending_quit = false;
                    if self.save_all_dirty() {
                        self.quit_confirmed = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    // 失败已切到问题标签，冲突/另存对话框接管
                }
                QAct::Discard => {
                    self.pending_quit = false;
                    self.quit_confirmed = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                QAct::Cancel => self.pending_quit = false,
                QAct::None => {}
            }
        }

        // 设置窗（偏好设置；所有变更经 persist_prefs 防抖落盘）
        if self.show_settings {
            let mut open = true;
            egui::Window::new(s.preferences)
                .open(&mut open)
                .default_width(420.0)
                .show(ctx, |ui| {
                    ScrollArea::vertical().max_height(560.0).show(ui, |ui| {
                        section_label(ui, pal, s.language);
                        ui.horizontal(|ui| {
                            if ui
                                .selectable_label(self.lang == Lang::Zh, "简体中文")
                                .clicked()
                            {
                                self.lang = Lang::Zh;
                            }
                            if ui
                                .selectable_label(self.lang == Lang::En, "English")
                                .clicked()
                            {
                                self.lang = Lang::En;
                            }
                        });
                        ui.add(
                            egui::Slider::new(&mut self.font_size, 11.0..=28.0).text(s.font_size),
                        );
                        ui.add(
                            egui::Slider::new(&mut self.line_height, 1.1..=2.2).text(s.line_height),
                        );
                        ui.add(
                            egui::Slider::new(&mut self.max_width, 520.0..=1400.0)
                                .text(s.max_width),
                        );
                        ui.checkbox(&mut self.auto_save, s.auto_save);
                        ui.checkbox(&mut self.show_line_numbers, s.show_line_numbers);
                        ui.add_space(design::SPACE_S);
                        ui.separator();
                        // 主题：当前 + 跟随系统时的浅/深两套（原版 followSystemTheme 等）
                        let theme_combo =
                            |ui: &mut egui::Ui,
                             id: &str,
                             label: &str,
                             idx: &mut usize,
                             dark: Option<bool>| {
                                ui.horizontal(|ui| {
                                    ui.label(label);
                                    egui::ComboBox::from_id_salt(id)
                                        .selected_text(THEMES[*idx].name)
                                        .show_ui(ui, |ui| {
                                            ScrollArea::vertical().max_height(360.0).show(
                                                ui,
                                                |ui| {
                                                    for (i, t) in THEMES.iter().enumerate().filter(
                                                        |(_, t)| {
                                                            dark.map(|d| t.dark == d)
                                                                .unwrap_or(true)
                                                        },
                                                    ) {
                                                        ui.selectable_value(
                                                            idx,
                                                            i,
                                                            format!(
                                                                "{} ({})",
                                                                t.name,
                                                                if t.dark {
                                                                    s.dark
                                                                } else {
                                                                    s.light
                                                                }
                                                            ),
                                                        );
                                                    }
                                                },
                                            );
                                        });
                                });
                            };
                        theme_combo(ui, "theme", s.theme, &mut self.theme_idx, None);
                        ui.checkbox(&mut self.follow_system_theme, s.follow_system);
                        if self.follow_system_theme {
                            theme_combo(
                                ui,
                                "light-theme",
                                s.light_theme,
                                &mut self.light_theme_idx,
                                Some(false),
                            );
                            theme_combo(
                                ui,
                                "dark-theme",
                                s.dark_theme,
                                &mut self.dark_theme_idx,
                                Some(true),
                            );
                        }
                        ui.add_space(design::SPACE_S);
                        ui.separator();
                        section_label(ui, pal, s.spellcheck);
                        // 拼写检查（原版 spellcheckerEnabled/NoUnderline/Language）
                        ui.checkbox(&mut self.spell_enabled, s.spellcheck);
                        if self.spell_enabled {
                            ui.checkbox(&mut self.spell_no_underline, s.spell_no_underline);
                            ui.horizontal(|ui| {
                                ui.label(format!(
                                    "{}: {}",
                                    s.custom_dict,
                                    self.spell.custom_words().len()
                                ));
                                if ui.button(s.spell_panel).clicked() {
                                    self.show_spell_panel = true;
                                }
                            });
                        }
                        ui.add_space(design::SPACE_S);
                        ui.separator();
                        section_label(ui, pal, s.pandoc_convert);
                        // Pandoc（原版 showPandocConvert + 路径检测）
                        ui.checkbox(&mut self.show_pandoc, s.show_pandoc);
                        ui.label(s.pandoc_path);
                        if ui.text_edit_singleline(&mut self.pandoc_path).changed() {
                            self.pandoc_detected = None;
                        }
                        ui.horizontal(|ui| {
                            match self.pandoc_info() {
                                Some((exe, version)) => {
                                    ui.label(
                                        RichText::new(format!("{version} · {}", exe.display()))
                                            .small()
                                            .color(pal.muted),
                                    );
                                }
                                None => {
                                    ui.label(
                                        RichText::new(s.pandoc_not_found)
                                            .small()
                                            .color(design::danger(pal)),
                                    );
                                }
                            }
                            if ui.button(s.pandoc_recheck).clicked() {
                                self.pandoc_detected = None;
                            }
                        });
                    });
                });
            self.show_settings = open;
        }

        // 拼写检查面板：拼错词 + 建议（点击替换全文）+ 加入自定义词典
        if self.show_spell_panel {
            let mut open = true;
            let hash = (self.active, self.tabs[self.active].rev);
            if self.spell_cache.as_ref().map(|(h, _)| *h) != Some(hash) {
                let found = self
                    .spell
                    .check_text(&self.tabs[self.active].source.clone());
                self.spell_cache = Some((hash, found));
            }
            let misspellings = self.spell_cache.as_ref().unwrap().1.clone();
            let mut fix: Option<(String, String)> = None;
            let mut learn: Option<String> = None;
            egui::Window::new(s.spell_panel)
                .open(&mut open)
                .default_width(460.0)
                .show(ctx, |ui| {
                    if misspellings.is_empty() {
                        empty_state(ui, pal, s.no_misspellings, "");
                    }
                    ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
                        for (word, count) in &misspellings {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new(format!("{word} ×{count}"))
                                        .color(design::danger(pal)),
                                );
                                for sug in self.spell.suggestions(word) {
                                    if ui.small_button(&sug).clicked() {
                                        fix = Some((word.clone(), sug));
                                    }
                                }
                                if ui.small_button(s.add_to_dict).clicked() {
                                    learn = Some(word.clone());
                                }
                            });
                        }
                    });
                });
            if let Some((word, sug)) = fix {
                let opts = search::SearchOptions {
                    regex: false,
                    case_sensitive: false,
                    whole_word: true,
                };
                let tab = &mut self.tabs[self.active];
                if let Ok((src, _)) = search::replace_all(&tab.source, &word, &sug, opts) {
                    tab.set_source(src, true);
                }
                self.spell_cache = None;
            }
            if let Some(word) = learn {
                self.spell.add_custom(&word);
                spell::save_custom_dictionary(self.spell.custom_words());
                self.spell_cache = None;
            }
            self.show_spell_panel = open;
        }

        // 命令面板（Ctrl+P）：命令 + 文件快速打开
        if self.command_open {
            let mut open = true;
            let mut chosen: Option<PathBuf> = None;
            egui::Window::new("⌘")
                .open(&mut open)
                .anchor(egui::Align2::CENTER_TOP, [0.0, 60.0])
                .default_width(520.0)
                .show(ctx, |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.command_text)
                            .desired_width(f32::INFINITY)
                            .hint_text(s.command_ph),
                    );
                    ui.add_space(design::SPACE_XS);
                    let q = self.command_text.to_lowercase();
                    // 文件清单缓存：打开面板/磁盘变更时才全树扫描，不每帧扫
                    if self.command_files_stale {
                        let mut files = vec![];
                        if let Some(f) = &self.folder.clone() {
                            collect_md_files(f, &mut files, 0);
                        }
                        files.extend(self.recent.clone());
                        self.command_files = files;
                        self.command_files_stale = false;
                    }
                    let files = self.command_files.clone();
                    ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                        for f in files
                            .iter()
                            .filter(|f| {
                                q.is_empty() || f.to_string_lossy().to_lowercase().contains(&q)
                            })
                            .take(30)
                        {
                            if nav_row(ui, pal, false, &f.to_string_lossy(), 0.0).clicked() {
                                chosen = Some(f.clone());
                            }
                        }
                    });
                });
            if let Some(f) = chosen {
                self.open_file(f);
                open = false;
            }
            self.command_open = open;
        }

        // 侧栏
        if self.show_sidebar && !self.focus_mode {
            egui::SidePanel::left("sidebar")
                .default_width(design::SIDEBAR_WIDTH)
                .min_width(200.0)
                .max_width(400.0)
                .frame(panel_frame(pal, 12, 12))
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        if ui
                            .selectable_label(
                                self.side_tab == SideTab::Files,
                                format!("▣ {}", s.files),
                            )
                            .clicked()
                        {
                            self.side_tab = SideTab::Files;
                        }
                        if ui
                            .selectable_label(
                                self.side_tab == SideTab::Search,
                                format!("⌕ {}", s.search),
                            )
                            .clicked()
                        {
                            self.side_tab = SideTab::Search;
                        }
                        if ui
                            .selectable_label(self.side_tab == SideTab::Toc, format!("☰ {}", s.toc))
                            .clicked()
                        {
                            self.side_tab = SideTab::Toc;
                        }
                        if ui.small_button("⚙").on_hover_text(s.settings).clicked() {
                            self.show_settings = true;
                        }
                    });
                    ui.separator();
                    match self.side_tab {
                        SideTab::Files => {
                            section_label(ui, pal, s.opened_files);
                            for i in 0..self.tabs.len() {
                                let t = self.tabs[i].title(s.untitled);
                                if nav_row(ui, pal, self.active == i, &t, 0.0).clicked() {
                                    self.active = i;
                                }
                            }
                            ui.separator();
                            if let Some(folder) = self.folder.clone() {
                                section_label(
                                    ui,
                                    pal,
                                    &folder
                                        .file_name()
                                        .map(|n| n.to_string_lossy().into_owned())
                                        .unwrap_or_default(),
                                );
                                ScrollArea::vertical().show(ui, |ui| {
                                    let mut ancestors: Vec<PathBuf> =
                                        std::fs::canonicalize(&folder).into_iter().collect();
                                    self.file_tree(ui, pal, &folder, 0, &mut ancestors);
                                });
                            } else {
                                empty_state(ui, pal, s.no_folder, "");
                                if ui.button(s.open_folder).clicked() {
                                    if let Some(p) = rfd::FileDialog::new().pick_folder() {
                                        self.open_folder(p);
                                    }
                                }
                            }
                        }
                        SideTab::Search => {
                            section_label(ui, pal, s.find_in_folder);
                            let resp = ui.add(
                                egui::TextEdit::singleline(&mut self.folder_query)
                                    .desired_width(f32::INFINITY)
                                    .hint_text(s.search_ph),
                            );
                            ui.checkbox(&mut self.case_sensitive, s.case_sensitive);
                            if resp.changed() {
                                // 防抖：停顿 300ms 才真扫全文件夹
                                self.folder_search_pending_since = Some(Instant::now());
                            }
                            if ui.button(s.search).clicked() {
                                self.folder_search_pending_since = None;
                                self.folder_search();
                            }
                            ui.separator();
                            if self.folder.is_none() {
                                empty_state(ui, pal, s.no_folder, "");
                            } else if self.folder_results.is_empty() && !self.folder_query.is_empty() {
                                empty_state(ui, pal, s.no_results, "");
                            }
                            let results = self.folder_results.clone();
                            ScrollArea::vertical().show(ui, |ui| {
                                for (path, line, text) in &results {
                                    let label = format!(
                                        "{}:{}\n{}",
                                        path.file_name()
                                            .map(|n| n.to_string_lossy().into_owned())
                                            .unwrap_or_default(),
                                        line,
                                        text
                                    );
                                    if nav_row(ui, pal, false, &label.replace('\n', "  "), 0.0)
                                        .clicked()
                                    {
                                        self.open_file(path.clone());
                                    }
                                }
                            });
                        }
                        SideTab::Toc => {
                            let toc = self.tabs[self.active].doc.toc();
                            if toc.is_empty() {
                                empty_state(ui, pal, s.no_heading, "");
                            }
                            ScrollArea::vertical().show(ui, |ui| {
                                for entry in &toc {
                                    let indent =
                                        (entry.level.saturating_sub(1)) as f32 * design::SPACE_L;
                                    let resp = nav_row(ui, pal, false, &entry.title, indent);
                                    if resp.clicked() {
                                        self.tabs[self.active].scroll_to_block =
                                            Some(entry.block_index);
                                    }
                                }
                            });
                        }
                    }
                });
        }

        // 查找替换条（普通/正则，区分大小写，全词；正则替换支持 $1 捕获组）
        if self.show_find {
            egui::TopBottomPanel::top("findbar")
                .frame(panel_frame(pal, 12, 4))
                .show(ctx, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(s.find);
                        let find_resp = ui.add(
                            find_input(&mut self.find_text)
                                .desired_width(design::FIND_INPUT_WIDTH)
                                .hint_text(s.search_ph),
                        );
                        if self.find_focus_pending {
                            find_resp.request_focus();
                            self.find_focus_pending = false;
                        }
                        if find_resp.changed() {
                            self.find_current = None;
                            self.find_current_range = None;
                        }
                        // Enter 下一个 / Shift+Enter 上一个（查找框聚焦时）
                        if let Some(dir) = find_bar_enter_dir(ui, &find_resp, self.ime_preedit) {
                            self.find_jump(dir);
                        }
                        ui.label(s.replace);
                        ui.add(
                            egui::TextEdit::singleline(&mut self.replace_text)
                                .desired_width(design::FIND_INPUT_WIDTH)
                                .hint_text(s.replace_ph),
                        );
                        if ui.checkbox(&mut self.case_sensitive, s.case_sensitive).changed()
                            || ui.checkbox(&mut self.search_whole_word, s.whole_word).changed()
                            || ui.checkbox(&mut self.search_regex, s.regex).changed()
                        {
                            self.find_current = None;
                            self.find_current_range = None;
                        }
                        let opts = self.search_options();
                        // 当前项/总数（匹配表走缓存，不每帧全文扫）
                        match search::count(&self.tabs[self.active].source, &self.find_text, opts) {
                            Ok(count) => {
                                let cur = self
                                    .find_current
                                    .filter(|i| *i < count)
                                    .map(|i| i + 1)
                                    .unwrap_or(0);
                                pill(ui, pal, &format!("{cur} / {count}"));
                            }
                            Err(e) => {
                                ui.label(
                                    RichText::new(format!("⚠ {}", e.lines().next().unwrap_or("")))
                                        .small()
                                        .color(design::danger(pal)),
                                );
                            }
                        }
                        let nav_btn = |ui: &mut egui::Ui, t: &str| {
                            ui.add(
                                egui::Button::new(t)
                                    .corner_radius(design::RADIUS_CONTROL)
                                    .min_size(egui::vec2(32.0, design::CONTROL_HEIGHT)),
                            )
                            .clicked()
                        };
                        if nav_btn(ui, "↑") {
                            self.find_jump(-1);
                        }
                        if nav_btn(ui, "↓") {
                            self.find_jump(1);
                        }
                        if ui.button(s.replace_one).clicked() && !self.find_text.is_empty() {
                            // 替换当前定位项，不再永远换第一处
                            self.replace_current();
                        }
                        if ui.button(s.replace_all).clicked() && !self.find_text.is_empty() {
                            let tab = &mut self.tabs[self.active];
                            match search::replace_all(
                                &tab.source,
                                &self.find_text,
                                &self.replace_text,
                                opts,
                            ) {
                                Ok((src, n)) if n > 0 => {
                                    tab.set_source(src, true);
                                    self.find_current = None;
                                    self.find_current_range = None;
                                    self.status = format!("{n}");
                                }
                                Ok(_) => {}
                                Err(e) => self.status = e.lines().next().unwrap_or("").to_string(),
                            }
                        }
                        if self.search_regex {
                            ui.label(RichText::new("$1").small().color(pal.muted));
                        }
                        if nav_btn(ui, "✕") {
                            self.show_find = false;
                            self.find_current_range = None;
                        }
                    });
                });
        }

        // 主区
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(pal.bg))
            .show(ctx, |ui| {
                let base_dir = self.tabs[self.active]
                    .path
                    .as_ref()
                    .and_then(|p| p.parent().map(|d| d.to_path_buf()));
                if self.mode == Mode::Source {
                    // 源码模式（原版 CodeMirror 对应物）：等宽编辑 + 行号。
                    // 直接编辑 tab.source，不每帧整篇克隆；打字只记
                    // pending_parse_since，停顿 200ms 才全文 parse。
                    let font_size = self.font_size;
                    let nums = if self.show_line_numbers {
                        let tab = &self.tabs[self.active];
                        match &self.line_numbers_cache {
                            Some((a, r, t)) if *a == self.active && *r == tab.rev => t.clone(),
                            _ => {
                                let t: String = (1..=tab.source.lines().count().max(1))
                                    .map(|n| n.to_string())
                                    .collect::<Vec<_>>()
                                    .join("\n");
                                self.line_numbers_cache =
                                    Some((self.active, tab.rev, t.clone()));
                                t
                            }
                        }
                    } else {
                        String::new()
                    };
                    ScrollArea::vertical().show(ui, |ui| {
                        ui.horizontal_top(|ui| {
                            if self.show_line_numbers {
                                ui.label(
                                    RichText::new(nums)
                                        .monospace()
                                        .size(font_size * 0.9)
                                        .color(pal.muted),
                                );
                            }
                            let mut out = egui::TextEdit::multiline(
                                &mut self.tabs[self.active].source,
                            )
                            .id(egui::Id::new("source-editor"))
                            .font(FontId::new(font_size * 0.95, FontFamily::Monospace))
                            .desired_width(f32::INFINITY)
                            .desired_rows(40)
                            .interactive(!self.read_only)
                            .show(ui);
                            if let Some(range) = out.cursor_range {
                                let r = range.as_sorted_char_range();
                                self.source_selection = Some((r.start, r.end));
                            }
                            if out.response.changed() {
                                let tab = &mut self.tabs[self.active];
                                tab.dirty = true;
                                tab.rev += 1;
                                self.pending_parse_since = Some(Instant::now());
                            }
                            if let Some(pending) = self.pending_source_cursor.take() {
                                apply_pending_cursor(&mut out, ui, pending);
                                self.source_selection = Some(pending);
                            }
                        });
                    });
                    return;
                }
                // 所见即所得（虚拟化）：只渲染可见区±800px 的块，
                // 不可见块用缓存/估算高度占位；不再每帧克隆全部块。
                let scroll_target = self.tabs[self.active].scroll_to_block.take();
                let editing = self.editing_block;
                let avail = ui.available_width();
                let content_w = (avail - design::SPACE_XXL * 2.0)
                    .max(200.0)
                    .min(self.max_width);
                // 块高缓存失效检查（标签/rev/宽度/字号）
                {
                    let tab = &self.tabs[self.active];
                    let key = (
                        self.active,
                        tab.rev,
                        (content_w * 10.0) as u32,
                        (self.font_size * 10.0) as u32,
                    );
                    let stale = match &self.block_heights {
                        Some((a, r, w, f, hs)) => {
                            (*a, *r, *w, *f) != key || hs.len() != tab.doc.blocks.len()
                        }
                        None => true,
                    };
                    if stale {
                        let hs: Vec<f32> = tab
                            .doc
                            .blocks
                            .iter()
                            .map(|b| estimate_block_height(b, content_w, self.font_size))
                            .collect();
                        self.block_heights = Some((key.0, key.1, key.2, key.3, hs));
                    }
                }
                let nblocks = self.tabs[self.active].doc.blocks.len();
                let viewport_clip = ui.clip_rect();
                ScrollArea::vertical().show(ui, |ui| {
                    let pad = ((avail - content_w) / 2.0).max(design::SPACE_XXL);
                    if self.typewriter {
                        ui.add_space(ui.available_height() * 0.35);
                    }
                    ui.horizontal(|ui| {
                        ui.add_space(pad);
                        ui.vertical(|ui| {
                            ui.set_width(content_w);
                            self.reading_block_geoms.clear();
                            for i in 0..nblocks {
                                let (is_heading, level) =
                                    match &self.tabs[self.active].doc.blocks[i] {
                                        Block::Heading { level, .. } => (true, *level),
                                        _ => (false, 0),
                                    };
                                ui.add_space(design::block_top_gap(is_heading, level, i == 0));
                                if Some(i) == scroll_target {
                                    ui.scroll_to_cursor(Some(egui::Align::TOP));
                                }
                                if editing == Some(i) {
                                    // 编辑块卡片感：accent 左竖条由 Frame 边框近似，
                                    // 与阅读块拉开层级（视觉，不改编辑逻辑）
                                    ui.label(
                                        RichText::new(format!("▎{}", s.editing_block))
                                            .small()
                                            .strong()
                                            .color(pal.accent),
                                    );
                                    let mut out = egui::TextEdit::multiline(
                                        &mut self.block_edit_text,
                                    )
                                    .id(egui::Id::new("block-editor"))
                                    .font(FontId::new(
                                        self.font_size * 0.95,
                                        FontFamily::Monospace,
                                    ))
                                    .desired_width(f32::INFINITY)
                                    .show(ui);
                                    if self.block_focus_pending {
                                        out.response.request_focus();
                                        self.block_focus_pending = false;
                                    }
                                    if let Some(range) = out.cursor_range {
                                        let r = range.as_sorted_char_range();
                                        self.block_selection = Some((r.start, r.end));
                                    }
                                    if let Some(pending) = self.pending_block_cursor.take() {
                                        apply_pending_cursor(&mut out, ui, pending);
                                        self.block_selection = Some(pending);
                                    }
                                    ui.horizontal(|ui| {
                                        if ui.button(s.apply).clicked() {
                                            self.apply_block_edit();
                                        }
                                        if ui.button(s.cancel).clicked() {
                                            self.editing_block = None;
                                        }
                                        ui.label(
                                            RichText::new(if self.lang == Lang::Zh {
                                                "Ctrl+Enter 应用并下一块 · Esc 取消"
                                            } else {
                                                "Ctrl+Enter apply+next · Esc cancel"
                                            })
                                            .small()
                                            .color(pal.muted),
                                        );
                                    });
                                } else {
                                    let h = self
                                        .block_heights
                                        .as_ref()
                                        .and_then(|(_, _, _, _, hs)| hs.get(i).copied())
                                        .unwrap_or(40.0);
                                    let top = ui.cursor().top();
                                    let clip = ui.clip_rect();
                                    if block_visible(top, h, clip.top(), clip.bottom())
                                        || Some(i) == scroll_target
                                    {
                                        // 只克隆可见块（借用冲突），不可见零克隆
                                        let block =
                                            self.tabs[self.active].doc.blocks[i].clone();
                                        let dim = self.focus_mode && editing.is_some();
                                        if dim {
                                            ui.set_opacity(0.35);
                                        }
                                        let clicked =
                                            self.render_block(ui, &block, base_dir.as_deref(), Some(i));
                                        if dim {
                                            ui.set_opacity(1.0);
                                        }
                                        // 实测高度回填缓存
                                        let measured = (ui.cursor().top() - top).max(1.0);
                                        if let Some((_, _, _, _, hs)) =
                                            &mut self.block_heights
                                        {
                                            if let Some(slot) = hs.get_mut(i) {
                                                *slot = measured;
                                            }
                                        }
                                        if clicked && !self.read_only {
                                            self.flush_parse();
                                            self.start_block_edit(i);
                                        }
                                    } else {
                                        ui.allocate_space(egui::vec2(content_w, h));
                                    }
                                }
                                ui.add_space(design::block_bottom_gap(is_heading, self.font_size));
                            }
                            // 脚注区
                            let footnotes = self.tabs[self.active].doc.footnotes.clone();
                            if !footnotes.is_empty() {
                                ui.separator();
                                for f in &footnotes {
                                    ui.horizontal_top(|ui| {
                                        ui.label(
                                            RichText::new(format!("[{}]", f.id)).color(pal.accent),
                                        );
                                        ui.vertical(|ui| {
                                            for b in &f.children {
                                                self.render_block(ui, b, base_dir.as_deref(), None);
                                            }
                                        });
                                    });
                                }
                            }
                            if self.typewriter {
                                ui.add_space(400.0);
                            }
                            self.update_reading_drag(ui, viewport_clip);
                        });
                    });
                });
            });
        self.frame_ms = frame_start.elapsed().as_secs_f32() * 1000.0;
    }
}

/// 面板 Frame：底色 panel + Fluent 内边距（水平/垂直，4px 阶梯）。
fn panel_frame(pal: Palette, h: i8, v: i8) -> egui::Frame {
    // 顶栏/侧栏/状态栏/查找栏统一：panel 底 + 1px border 分隔内容区，
    // 层级靠底色与边线，不靠阴影（Fluent 浮层才用阴影）。
    egui::Frame::NONE
        .fill(pal.panel)
        .stroke(egui::Stroke::new(1.0_f32, pal.border))
        .inner_margin(egui::Margin::symmetric(h, v))
}

/// 分组小标题：Caption 字号 + muted + 上方留白，设置页/侧栏共用，
/// 代替到处 strong 大字抢层级。
fn section_label(ui: &mut egui::Ui, pal: Palette, text: &str) {
    ui.add_space(design::SPACE_S);
    ui.label(
        RichText::new(text)
            .size(design::FONT_CAPTION)
            .strong()
            .color(pal.muted),
    );
    ui.add_space(design::SPACE_XS);
}

/// 空状态：虚线感卡片（surface 底 + border + 8px 圆角）居中说明，
/// 代替一行裸文字贴在左上角。hint 可为空串。
fn empty_state(ui: &mut egui::Ui, pal: Palette, title: &str, hint: &str) {
    ui.add_space(design::SPACE_L);
    egui::Frame::NONE
        .fill(design::surface(pal, 1))
        .stroke(egui::Stroke::new(1.0_f32, pal.border))
        .corner_radius(design::RADIUS_CARD)
        .inner_margin(egui::Margin::same(design::SPACE_L as i8))
        .show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(title).color(pal.muted));
                if !hint.is_empty() {
                    ui.add_space(design::SPACE_XS);
                    ui.label(RichText::new(hint).small().color(pal.muted));
                }
            });
        });
    ui.add_space(design::SPACE_S);
}

/// 全宽导航行（侧栏文件/目录/搜索结果、命令面板、主题列表共用）：
/// 32px 行高、左对齐、hover/pressed/selected 三态底色，
/// selected 左侧 3px accent 竖条。indent 为树缩进。
fn nav_row(
    ui: &mut egui::Ui,
    pal: Palette,
    selected: bool,
    label: &str,
    indent: f32,
) -> egui::Response {
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(width, design::ROW_HEIGHT),
        egui::Sense::click(),
    );
    if ui.is_rect_visible(rect) {
        let fill = if selected {
            design::selected_fill(pal)
        } else if resp.is_pointer_button_down_on() {
            design::surface(pal, 3)
        } else if resp.hovered() {
            design::surface(pal, 2)
        } else {
            Color32::TRANSPARENT
        };
        let painter = ui.painter().with_clip_rect(rect);
        painter.rect_filled(rect, design::RADIUS_CONTROL, fill);
        if selected {
            let bar = egui::Rect::from_min_size(
                rect.min + egui::vec2(0.0, design::SPACE_XS),
                egui::vec2(3.0, design::ROW_HEIGHT - design::SPACE_S),
            );
            painter.rect_filled(bar, 2.0, pal.accent);
        }
        painter.text(
            rect.min + egui::vec2(design::SPACE_M + indent, design::ROW_HEIGHT / 2.0),
            egui::Align2::LEFT_CENTER,
            label,
            FontId::new(design::FONT_BODY, FontFamily::Proportional),
            pal.text,
        );
    }
    resp
}

/// 状态胶囊：模式/计数等短状态，pill 圆角 + surface 底 + Caption 字。
fn pill(ui: &mut egui::Ui, pal: Palette, text: &str) {
    egui::Frame::NONE
        .fill(design::surface(pal, 1))
        .corner_radius(design::RADIUS_PILL)
        .inner_margin(egui::Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).small().color(pal.muted));
        });
}

fn install_cjk_font(ctx: &egui::Context) {
    let candidates = [
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
        "C:\\Windows\\Fonts\\msyh.ttc",
        "/System/Library/Fonts/PingFang.ttc",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            let mut fonts = egui::FontDefinitions::default();
            fonts
                .font_data
                .insert("cjk".into(), egui::FontData::from_owned(bytes).into());
            fonts
                .families
                .entry(FontFamily::Proportional)
                .or_default()
                .insert(0, "cjk".into());
            fonts
                .families
                .entry(FontFamily::Monospace)
                .or_default()
                .push("cjk".into());
            ctx.set_fonts(fonts);
            return;
        }
    }
}

/// 无头入口读文件：与 GUI 打开同一大小上限 + decode_bytes（GBK 可读），
/// 失败返回错误而非 expect panic。
fn read_input_limited(path: &Path) -> Result<String, String> {
    // BUG13：统一走 core 的 decode_bytes 读取入口（大小上限 + GBK/UTF-16 回退）
    reader_core::read_text_file(path).map_err(|e| e.to_string())
}

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(|a| a.as_str()) == Some("--list-themes") {
        use std::io::Write;
        let mut out = std::io::stdout().lock();
        for t in THEMES {
            let _ = writeln!(
                out,
                "{}\t{}\t{}",
                t.id,
                t.name,
                if t.dark { "dark" } else { "light" }
            );
        }
        let _ = writeln!(out, "total: {}", THEMES.len());
        return Ok(());
    }
    if args.first().map(|a| a.as_str()) == Some("--check-pandoc") {
        let pref = prefs::Preferences::load();
        match pandoc::detect(&pref.pandoc_path) {
            Some(exe) => println!(
                "{} ({})",
                pandoc::version(&exe).unwrap_or_default(),
                exe.display()
            ),
            None => {
                println!("pandoc not found");
                std::process::exit(1);
            }
        }
        return Ok(());
    }
    // 无头 Pandoc 导出：--pandoc-export <in.md> <out> [docx|odt|epub|...]
    if args.len() >= 3 && args[0] == "--pandoc-export" {
        let input = PathBuf::from(&args[1]);
        let output = PathBuf::from(&args[2]);
        let fmt_id = args
            .get(3)
            .map(|s| s.as_str())
            .or_else(|| output.extension().and_then(|e| e.to_str()))
            .unwrap_or("docx");
        let Some(format) = pandoc::format_by_id(fmt_id) else {
            eprintln!(
                "未知格式 {fmt_id}，可选: {}",
                pandoc::FORMATS
                    .iter()
                    .map(|f| f.id)
                    .collect::<Vec<_>>()
                    .join(" ")
            );
            std::process::exit(2);
        };
        let pref = prefs::Preferences::load();
        let Some(exe) = pandoc::detect(&pref.pandoc_path) else {
            eprintln!("未检测到 Pandoc，请先安装（https://pandoc.org/installing.html）");
            std::process::exit(1);
        };
        let src = match read_input_limited(&input) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("读取输入失败：{e}");
                std::process::exit(1);
            }
        };
        let doc = reader_core::parse(&src);
        let title = doc.title();
        match pandoc::export(
            &exe,
            &src,
            &output,
            format,
            &pandoc::ExportOptions {
                resource_dir: input.parent(),
                title: title.as_deref(),
                language: Some("zh-CN"),
            },
        ) {
            Ok(w) => {
                if !w.is_empty() {
                    eprintln!("pandoc: {w}");
                }
                println!("{}", output.display());
            }
            Err(e) => {
                eprintln!("pandoc 导出失败: {e}");
                std::process::exit(1);
            }
        }
        return Ok(());
    }
    // 无头导出 WebView 页面：--web-export <in.md> <out-dir>
    if args.len() >= 3 && args[0] == "--web-export" {
        let src = match read_input_limited(Path::new(&args[1])) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("读取输入失败：{e}");
                std::process::exit(1);
            }
        };
        let doc = reader_core::parse(&src);
        let title = doc.title().unwrap_or_else(|| "untitled".into());
        let page = match web::write_editor(&doc, &title, Path::new(&args[2])) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("写入 Web 编辑器失败：{e}");
                std::process::exit(1);
            }
        };
        println!("{}", page.display());
        return Ok(());
    }
    let mut screenshot = None;
    let mut paths = vec![];
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--screenshot" && i + 1 < args.len() {
            screenshot = Some(PathBuf::from(&args[i + 1]));
            i += 2;
        } else {
            paths.push(PathBuf::from(&args[i]));
            i += 1;
        }
    }
    if paths.is_empty() {
        let sample = PathBuf::from("examples/sample.md");
        if sample.exists() {
            paths.push(sample);
        }
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 840.0])
            .with_title("MarkText Reader"),
        ..Default::default()
    };
    eframe::run_native(
        "MarkText Reader",
        options,
        Box::new(move |cc| {
            install_cjk_font(&cc.egui_ctx);
            Ok(Box::new(App::new(paths, screenshot)))
        }),
    )
}

#[cfg(test)]
mod data_protection_tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "marktext-reader-test-{}-{tag}-{:x}",
            std::process::id(),
            content_hash(format!("{tag}{:?}", Instant::now()).as_bytes())
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn disk_conflict_blocks_autosave_and_manual_until_acknowledged() {
        // BUG03: 外部修改后自动/手动保存都不得静默覆盖
        let dir = temp_dir("conflict");
        let path = dir.join("a.md");
        std::fs::write(&path, "原始\n").unwrap();
        let mut tab = Tab::new(Some(path.clone()), "原始\n".into());
        tab.set_source("我的修改\n".into(), false);
        std::fs::write(&path, "外部修改\n").unwrap();
        let state = disk_state(&path, tab.disk_hash, &tab.source);
        assert_eq!(state, DiskState::Changed);
        assert_eq!(
            save_decision(state, true, false),
            SaveDecision::RefuseConflict
        );
        assert_eq!(
            save_decision(state, false, false),
            SaveDecision::RefuseConflict
        );
        // changed_on_disk 标记本身也拦自动保存
        assert_eq!(
            save_decision(DiskState::Unchanged, true, true),
            SaveDecision::SkipAutosave
        );
        // 用户选「保留我的」确认已知版本后才可覆盖；再被外部改仍拦
        acknowledge_disk(&mut tab);
        assert_eq!(
            disk_state(&path, tab.disk_hash, &tab.source),
            DiskState::Unchanged
        );
        std::fs::write(&path, "外部又改\n").unwrap();
        assert_eq!(
            disk_state(&path, tab.disk_hash, &tab.source),
            DiskState::Changed
        );
        // 磁盘内容与当前一致 / 被删
        std::fs::write(&path, "我的修改\n").unwrap();
        assert_eq!(
            disk_state(&path, tab.disk_hash, &tab.source),
            DiskState::SameAsSource
        );
        std::fs::remove_file(&path).unwrap();
        assert_eq!(
            disk_state(&path, tab.disk_hash, &tab.source),
            DiskState::Deleted
        );
        assert_eq!(
            save_decision(DiskState::Deleted, true, false),
            SaveDecision::SkipAutosave
        );
        assert_eq!(
            save_decision(DiskState::Deleted, false, false),
            SaveDecision::Write
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_save_as_keeps_original_path() {
        // BUG04: 写入失败（等价于取消前先清 path 的旧 bug）不得丢原路径
        let dir = temp_dir("saveas");
        let orig = dir.join("orig.md");
        std::fs::write(&orig, "x\n").unwrap();
        let mut tab = Tab::new(Some(orig.clone()), "x\n".into());
        tab.set_source("y\n".into(), false);
        let bad = dir.join("no-such-dir").join("new.md");
        assert!(write_tab_source(&mut tab, bad).is_err());
        assert_eq!(tab.path.as_deref(), Some(orig.as_path()));
        assert!(tab.dirty);
        // 写成功才换 path 并清 dirty/更新磁盘版本
        let new = dir.join("new.md");
        write_tab_source(&mut tab, new.clone()).unwrap();
        assert_eq!(tab.path.as_deref(), Some(new.as_path()));
        assert!(!tab.dirty);
        assert_eq!(std::fs::read_to_string(&new).unwrap(), "y\n");
        assert_eq!(
            disk_state(&new, tab.disk_hash, &tab.source),
            DiskState::Unchanged
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn close_and_quit_state_machine() {
        // BUG05
        assert_eq!(close_action(true), CloseAction::Confirm);
        assert_eq!(close_action(false), CloseAction::CloseNow);
        assert_eq!(quit_action(true, false), QuitAction::Confirm);
        assert_eq!(quit_action(true, true), QuitAction::Allow);
        assert_eq!(quit_action(false, false), QuitAction::Allow);
        assert_eq!(active_after_close(2, 0, 2), 1);
        assert_eq!(active_after_close(0, 0, 2), 0);
        assert_eq!(active_after_close(2, 2, 2), 1);
        assert_eq!(active_after_close(0, 0, 1), 0);
    }

    #[test]
    fn block_edit_preserves_footnote_formatting() {
        // BUG12: 脚注里的粗体/链接/代码曾被 block_plain 抹掉
        let src =
            "正文[^1]。\n\n第二段。\n\n[^1]: **粗体** 与 [链接](https://example.com) 和 `代码`\n";
        let doc = reader_core::parse(src);
        assert_eq!(doc.footnotes.len(), 1);
        let rebuilt = rebuild_source(&doc, 1, "改过的第二段。");
        assert!(rebuilt.contains("改过的第二段。"), "{rebuilt}");
        assert!(rebuilt.contains("**粗体**"), "{rebuilt}");
        assert!(rebuilt.contains("[链接](https://example.com)"), "{rebuilt}");
        assert!(rebuilt.contains("`代码`"), "{rebuilt}");
        // 重组后可再解析，脚注仍在
        let doc2 = reader_core::parse(&rebuilt);
        assert_eq!(doc2.footnotes.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn file_tree_and_collect_do_not_follow_symlink_cycles() {
        // BUG14: a/loop -> .. 成环曾可无限递归/重复扫描
        let dir = temp_dir("tree");
        let sub = dir.join("sub");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(dir.join("a.md"), "a").unwrap();
        std::fs::write(sub.join("b.md"), "b").unwrap();
        std::os::unix::fs::symlink(&dir, sub.join("loop")).unwrap();
        std::os::unix::fs::symlink(&sub, dir.join("alias")).unwrap();
        assert_eq!(tree_dir_action(&sub.join("loop"), 1, &[]), TreeDir::Symlink);
        assert_eq!(tree_dir_action(&sub, MAX_TREE_DEPTH, &[]), TreeDir::TooDeep);
        let canon = std::fs::canonicalize(&sub).unwrap();
        assert_eq!(tree_dir_action(&sub, 1, &[canon]), TreeDir::Cycle);
        let mut files = vec![];
        collect_md_files(&dir, &mut files, 0);
        files.sort();
        assert_eq!(files.len(), 2, "{files:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wrap_range_wraps_selection_only_and_toggles() {
        // 只包选区，不动其余文本；新选区仍选中原文
        let (out, a, b) = wrap_range("你好世界", 2, 4, "**", "**");
        assert_eq!(out, "你好**世界**");
        assert_eq!((a, b), (4, 6));
        // 已带标记再按一次去掉（toggle）
        let (out, a, b) = wrap_range("你好**世界**", 2, 8, "**", "**");
        assert_eq!(out, "你好世界");
        assert_eq!((a, b), (2, 4));
        // 无选区在光标处插入标记对
        let (out, a, b) = wrap_range("ab", 1, 1, "*", "*");
        assert_eq!(out, "a**b");
        assert_eq!((a, b), (2, 2));
        // 行首前缀作用于选区覆盖的行，再按去掉
        let (out, _, _) = prefix_lines("甲\n乙\n丙", 2, 3, "- ");
        assert_eq!(out, "甲\n- 乙\n丙");
        let (out, _, _) = prefix_lines("甲\n- 乙\n丙", 2, 5, "- ");
        assert_eq!(out, "甲\n乙\n丙");
    }

    #[test]
    fn key_action_exact_modifiers_no_shift_misfire() {
        use egui::Key::*;
        assert_eq!(key_action(true, false, false, S), Some(KeyAction::Save));
        assert_eq!(key_action(true, true, false, S), Some(KeyAction::SaveAs));
        assert_eq!(key_action(true, false, false, Z), Some(KeyAction::Undo));
        assert_eq!(key_action(true, true, false, Z), Some(KeyAction::Redo));
        // 原版语义：Ctrl+N 新窗口、Ctrl+T 新标签、Ctrl+E 源码、Ctrl+J 侧栏、Ctrl+K 目录
        assert_eq!(key_action(true, false, false, N), Some(KeyAction::NewWindow));
        assert_eq!(key_action(true, false, false, T), Some(KeyAction::NewTab));
        assert_eq!(key_action(true, false, false, E), Some(KeyAction::ToggleSource));
        assert_eq!(key_action(true, false, false, J), Some(KeyAction::ToggleSidebar));
        assert_eq!(key_action(true, false, false, K), Some(KeyAction::ToggleToc));
        assert_eq!(key_action(true, false, false, W), Some(KeyAction::CloseTab));
        assert_eq!(key_action(true, false, false, Tab), Some(KeyAction::NextTab));
        assert_eq!(key_action(true, true, false, Tab), Some(KeyAction::PrevTab));
        assert_eq!(key_action(true, false, false, B), Some(KeyAction::Bold));
        assert_eq!(key_action(true, false, false, I), Some(KeyAction::Italic));
        assert_eq!(key_action(true, false, false, H), Some(KeyAction::BulletList));
        assert_eq!(key_action(true, false, false, Enter), Some(KeyAction::BlockApplyNext));
        assert_eq!(key_action(false, false, false, F3), Some(KeyAction::FindNext));
        assert_eq!(key_action(false, true, false, F3), Some(KeyAction::FindPrev));
        // 无 Ctrl 不触发；Alt 只认原版 Ctrl+Alt 组合
        assert_eq!(key_action(false, false, false, S), None);
        assert_eq!(key_action(true, false, true, S), None);
        assert_eq!(key_action(true, false, true, E), Some(KeyAction::ExportPdf));
        assert_eq!(key_action(true, false, true, D), Some(KeyAction::Duplicate));
        assert_eq!(key_action(true, false, true, X), Some(KeyAction::TaskList));
        assert_eq!(key_action(true, false, true, R), Some(KeyAction::ReadOnly));
        assert_eq!(key_action(false, false, true, E), None);
        assert_eq!(key_action(true, true, true, E), None);
    }

    #[test]
    fn block_virtualization_estimate_and_visibility() {
        let doc = reader_core::parse("## 标题\n\n短段。\n\n");
        let h = estimate_block_height(&doc.blocks[1], 700.0, 16.0);
        assert!((24.0..80.0).contains(&h), "{h}");
        // 长段估高大于短段
        let long = reader_core::parse(&"长".repeat(2000));
        assert!(estimate_block_height(&long.blocks[0], 700.0, 16.0) > h * 3.0);
        // 可见判定含 overscan
        assert!(block_visible(0.0, 50.0, 0.0, 800.0));
        assert!(block_visible(1500.0, 50.0, 0.0, 800.0)); // overscan 内
        assert!(!block_visible(5000.0, 50.0, 0.0, 800.0));
        assert!(!block_visible(-5000.0, 50.0, 0.0, 800.0));
    }

    #[test]
    fn drop_filter_extensions() {
        assert!(drop_acceptable(Path::new("a.md")));
        assert!(drop_acceptable(Path::new("a.MARKDOWN")));
        assert!(drop_acceptable(Path::new("a.txt")));
        assert!(!drop_acceptable(Path::new("a.png")));
        assert!(!drop_acceptable(Path::new("a.exe")));
        assert!(!drop_acceptable(Path::new("noext")));
        assert!(drop_acceptable(Path::new("."))); // 文件夹
    }

    #[test]
    fn bug18_block_edit_keeps_hard_break_spaces() {
        // 编辑块以硬换行结尾（行尾两空格），重组时只去结尾换行、不削空格
        let doc = reader_core::parse("第一段。\n\n第二段。\n");
        let rebuilt = rebuild_source(&doc, 1, "改过的第二段  \n\n");
        assert!(rebuilt.contains("改过的第二段  \n"), "{rebuilt:?}");
        assert_eq!(trim_trailing_newlines("foo  \r\n\n"), "foo  ");
        assert_eq!(trim_trailing_newlines("foo\n\n"), "foo");
    }
}

#[cfg(test)]
mod find_focus_tests {
    use super::*;

    fn raw_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(800.0, 600.0),
            )),
            ..Default::default()
        }
    }

    fn key_ev(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    fn test_app(src: &str, query: &str) -> App {
        let mut app = App::new(Vec::new(), None);
        app.auto_save = false;
        app.mode = Mode::Wysiwyg;
        app.show_find = true;
        app.tabs = vec![Tab::new(None, src.to_string())];
        app.active = 0;
        app.find_text = query.to_string();
        app
    }

    #[test]
    fn find_bar_enter_keeps_focus_and_consumes_event() {
        let ctx = egui::Context::default();
        let mut text = "foo".to_string();
        let find_id = egui::Id::new("find-input");

        let _ = ctx.run(raw_input(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                find_input(&mut text).show(ui).response.request_focus();
            });
        });
        assert_eq!(ctx.memory(|m| m.focused()), Some(find_id));

        let mut input = raw_input();
        input
            .events
            .push(key_ev(egui::Key::Enter, egui::Modifiers::NONE));
        let mut dir = None;
        let mut has_focus_after_add = false;
        let mut enter_still_in_events = true;
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let resp = ui.add(find_input(&mut text));
                has_focus_after_add = resp.has_focus();
                dir = find_bar_enter_dir(ui, &resp, false);
                enter_still_in_events = ui.input(|i| i.key_pressed(egui::Key::Enter));
            });
        });
        assert!(has_focus_after_add, "Enter 后查找框应仍持有焦点");
        assert_eq!(dir, Some(1));
        assert!(!enter_still_in_events, "Enter 事件应已被消费");
        assert_eq!(ctx.memory(|m| m.focused()), Some(find_id), "下一帧焦点不丢");
    }

    #[test]
    fn find_bar_shift_enter_and_ime_guard() {
        let ctx = egui::Context::default();
        let mut text = "foo".to_string();
        let find_id = egui::Id::new("find-input");

        let _ = ctx.run(raw_input(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                find_input(&mut text).show(ui).response.request_focus();
            });
        });

        let mut shift_input = raw_input();
        shift_input
            .events
            .push(key_ev(egui::Key::Enter, egui::Modifiers::SHIFT));
        let mut shift_dir = None;
        let _ = ctx.run(shift_input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let resp = ui.add(find_input(&mut text));
                shift_dir = find_bar_enter_dir(ui, &resp, false);
            });
        });
        assert_eq!(shift_dir, Some(-1));
        assert_eq!(ctx.memory(|m| m.focused()), Some(find_id));

        let mut ime_input = raw_input();
        ime_input
            .events
            .push(key_ev(egui::Key::Enter, egui::Modifiers::NONE));
        let mut ime_dir = Some(99);
        let mut ime_consumed = false;
        let _ = ctx.run(ime_input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let resp = ui.add(find_input(&mut text));
                ime_dir = find_bar_enter_dir(ui, &resp, true);
                ime_consumed = !ui.input(|i| i.key_pressed(egui::Key::Enter));
            });
        });
        assert_eq!(ime_dir, None);
        assert!(ime_consumed);
        assert_eq!(ctx.memory(|m| m.focused()), Some(find_id));
    }

    #[test]
    fn find_enter_navigation_and_backspace_only_edit_find_text() {
        let src = "alpha foo\n\nbeta foo\n\ngamma foo\n\ndelta foo\n";
        let mut app = test_app(src, "foo");
        let ctx = egui::Context::default();
        let find_id = egui::Id::new("find-input");

        let _ = ctx.run(raw_input(), |ctx| {
            egui::TopBottomPanel::top("findbar").show(ctx, |ui| {
                let resp = ui.add(find_input(&mut app.find_text));
                resp.request_focus();
            });
        });

        let steps = [
            (egui::Modifiers::NONE, 0usize),
            (egui::Modifiers::NONE, 1usize),
            (egui::Modifiers::SHIFT, 0usize),
            (egui::Modifiers::SHIFT, 3usize),
        ];
        for (modifiers, expected_idx) in steps {
            let mut input = raw_input();
            input.events.push(key_ev(egui::Key::Enter, modifiers));
            let _ = ctx.run(input, |ctx| {
                egui::TopBottomPanel::top("findbar").show(ctx, |ui| {
                    let resp = ui.add(find_input(&mut app.find_text));
                    if let Some(dir) = find_bar_enter_dir(ui, &resp, app.ime_preedit) {
                        app.find_jump(dir);
                    }
                });
            });
            assert_eq!(app.find_current, Some(expected_idx), "mods={modifiers:?}");
            assert_eq!(
                ctx.memory(|m| m.focused()),
                Some(find_id),
                "每次跳转后焦点必须留在查找框"
            );
        }
        assert_eq!(app.find_current_range, Some((3, 6, 9)));
        assert_eq!(app.tabs[0].source, src, "在查找框按回车不得改文档");

        let mut bs = raw_input();
        bs.events
            .push(key_ev(egui::Key::Backspace, egui::Modifiers::NONE));
        let mut changed_cleared = false;
        let _ = ctx.run(bs, |ctx| {
            egui::TopBottomPanel::top("findbar").show(ctx, |ui| {
                let resp = ui.add(find_input(&mut app.find_text));
                if resp.changed() {
                    app.find_current = None;
                    app.find_current_range = None;
                    changed_cleared = true;
                }
            });
        });
        assert!(
            changed_cleared,
            "Backspace 应由查找框 TextEdit 消费并触发 changed"
        );
        assert_eq!(app.find_text, "fo");
        assert_eq!(app.find_current, None);
        assert_eq!(app.find_current_range, None);
        assert_eq!(app.tabs[0].source, src);
    }

    #[test]
    fn find_jump_ranges_pending_cursor_and_highlight_order() {
        let src = "alpha foo\n\nbeta foo\n\ngamma foo\n\ndelta foo\n";
        let mut app = test_app(src, "foo");
        app.find_jump(1);
        assert_eq!(app.find_current, Some(0));
        assert_eq!(app.find_current_range, Some((0, 6, 9)));
        assert!(
            app.pending_source_cursor.is_none(),
            "阅读态不残留源码定位焦点"
        );

        app.mode = Mode::Source;
        app.find_jump(1);
        assert_eq!(app.find_current, Some(1));
        assert!(
            app.pending_source_cursor.is_some(),
            "源码模式照常定位源码选区"
        );
        app.mode = Mode::Wysiwyg;
        app.find_jump(1);
        assert!(
            app.pending_source_cursor.is_none(),
            "切回阅读态清掉旧 pending"
        );

        let blocks = app.tabs[0].doc.blocks.clone();
        app.apply_reading_blocks(blocks, reading::ReadingCursor::new(0, 0));
        assert!(app.find_current_range.is_none());

        let orange = Color32::from_rgba_unmultiplied(255, 145, 0, 215);
        let blue = Color32::from_rgb(180, 215, 255);
        let yellow = Color32::from_rgba_unmultiplied(255, 213, 79, 110);
        let mut job = LayoutJob::simple(
            "中文 foo 与 foo".to_string(),
            FontId::proportional(16.0),
            Color32::BLACK,
            400.0,
        );
        let orig_bg = job.sections[0].format.background;
        let ranges = vec![(3, 6, yellow), (1, 8, blue), (3, 6, orange)];
        apply_job_highlights(&mut job, &ranges);
        let bg_at = |char_idx: usize| {
            let b = char_to_byte("中文 foo 与 foo", char_idx);
            job.sections
                .iter()
                .find(|s| s.byte_range.contains(&b))
                .map(|s| s.format.background)
        };
        assert_eq!(bg_at(4), Some(orange), "重叠处当前橙色最后写入生效");
        assert_eq!(bg_at(2), Some(blue), "选区非当前项部分仍为蓝底");
        assert_eq!(bg_at(0), Some(orig_bg), "未选中部分保持原背景");
    }
}

#[cfg(test)]
mod reading_drag_tests {
    use super::*;

    fn raw_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(800.0, 600.0),
            )),
            ..Default::default()
        }
    }

    fn move_ev(p: egui::Pos2) -> egui::Event {
        egui::Event::PointerMoved(p)
    }

    fn btn_ev(p: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos: p,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn render_frame(app: &mut App, ctx: &egui::Context, events: Vec<egui::Event>) {
        let mut input = raw_input();
        input.events = events;
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let clip = ui.clip_rect();
                egui::ScrollArea::vertical().show(ui, |ui| {
                    app.reading_block_geoms.clear();
                    for i in 0..app.tabs[0].doc.blocks.len() {
                        if app.editing_block != Some(i) {
                            let block = app.tabs[0].doc.blocks[i].clone();
                            let clicked = app.render_block(ui, &block, None, Some(i));
                            if clicked && !app.read_only {
                                app.start_block_edit(i);
                            }
                        }
                    }
                    app.update_reading_drag(ui, clip);
                });
            });
        });
    }

    fn pos_at_char(app: &App, idx: usize, char_idx: usize) -> egui::Pos2 {
        let (_, rect, galley) = app
            .reading_block_geoms
            .iter()
            .find(|(i, _, _)| *i == idx)
            .unwrap();
        galley
            .pos_from_cursor(egui::text::CCursor::new(char_idx))
            .translate(rect.min.to_vec2())
            .left_center()
    }

    fn app_with_blocks(blocks_src: &str) -> App {
        let mut app = App::new(Vec::new(), None);
        app.auto_save = false;
        app.mode = Mode::Wysiwyg;
        app.read_only = false;
        app.tabs = vec![Tab::new(None, blocks_src.to_string())];
        app.active = 0;
        app
    }

    #[test]
    fn locate_drag_block_gaps_and_edges() {
        let r0 = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(200.0, 20.0));
        let r2 = egui::Rect::from_min_max(egui::pos2(0.0, 40.0), egui::pos2(200.0, 60.0));
        let rows = vec![(0usize, r0), (2usize, r2)];
        assert_eq!(locate_drag_block(&[], 10.0), None);
        assert_eq!(locate_drag_block(&rows, -5.0), Some((0, DragY::TopEdge)));
        assert_eq!(locate_drag_block(&rows, 10.0), Some((0, DragY::Inside)));
        assert_eq!(locate_drag_block(&rows, 30.0), Some((0, DragY::BottomEdge))); // 平局取上块
        assert_eq!(locate_drag_block(&rows, 36.0), Some((2, DragY::TopEdge)));
        assert_eq!(locate_drag_block(&rows, 50.0), Some((2, DragY::Inside)));
        assert_eq!(locate_drag_block(&rows, 90.0), Some((2, DragY::BottomEdge)));
    }

    #[test]
    fn mouse_drag_crosses_blocks_keeps_anchor_and_persists_on_release() {
        let mut app = app_with_blocks("abcdefgh\n\nijklmnopqr\n\nstuvwxyz\n");
        let ctx = egui::Context::default();
        render_frame(&mut app, &ctx, vec![]); // 布局帧拿到矩形

        let start = pos_at_char(&app, 0, 2);
        let target = pos_at_char(&app, 1, 4);

        render_frame(&mut app, &ctx, vec![move_ev(start), btn_ev(start, true)]);
        let a_off = app.reading_cursor.unwrap().offset;
        assert_eq!(app.reading_cursor.unwrap().block, 0);
        assert_eq!(app.reading_cursor.unwrap().anchor, Some((0, a_off)));
        assert!(app.reading_drag_active);

        // 一帧内直接移入第二段：锚点不变，活动端进入块 1
        render_frame(&mut app, &ctx, vec![move_ev(target)]);
        let cur = app.reading_cursor.unwrap();
        assert_eq!(cur.block, 1);
        assert!((cur.offset as i32 - 4).abs() <= 1, "offset={}", cur.offset);
        assert_eq!(cur.anchor, Some((0, a_off)));
        let sel = cur.selection().unwrap();
        assert_eq!(sel.0, (0, a_off));
        assert_eq!(sel.1 .0, 1);

        // 松开鼠标后再跑两帧：选区不塌缩、拖选状态结束
        render_frame(&mut app, &ctx, vec![btn_ev(target, false)]);
        render_frame(&mut app, &ctx, vec![]);
        assert!(!app.reading_drag_active);
        assert_eq!(app.reading_cursor.unwrap().selection(), Some(sel));
        assert_eq!(app.tabs[0].source, "abcdefgh\n\nijklmnopqr\n\nstuvwxyz\n");

        // 鼠标拖选后接力 Shift+ArrowRight：锚点不变、右端扩展 1 字符
        let mut input = raw_input();
        input.events.push(egui::Event::Key {
            key: egui::Key::ArrowRight,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::SHIFT,
        });
        let before_end = app.reading_cursor.unwrap().offset;
        let _ = ctx.run(input, |ctx| {
            app.handle_reading_keys(ctx, true);
        });
        let after = app.reading_cursor.unwrap();
        assert_eq!(after.anchor, Some((0, a_off)));
        assert!(after.offset >= before_end, "Shift+Right 应从活动端扩展");
    }

    #[test]
    fn mouse_drag_reverse_and_over_non_reading_block() {
        let md = "第一段文字 abcdef\n\n```\ncode block here\n```\n\n第二段文字 ijkl\n\n第三段文字 mnop\n";
        let mut app = app_with_blocks(md);
        let ctx = egui::Context::default();
        render_frame(&mut app, &ctx, vec![]);
        // 顶层块下标：0 段、1 代码块、2 段、3 段（段落纯文本含空格/汉字，长度按模型计）
        assert!(!reading::is_reading_block(&app.tabs[0].doc.blocks[1]));

        // 反向拖动：从块 2 拖到块 0，选区归一化后 sel.0 在块 0
        let start = pos_at_char(&app, 2, 3);
        let end = pos_at_char(&app, 0, 2);
        render_frame(&mut app, &ctx, vec![move_ev(start), btn_ev(start, true)]);
        render_frame(&mut app, &ctx, vec![move_ev(end)]);
        render_frame(&mut app, &ctx, vec![btn_ev(end, false)]);
        let sel = app.reading_cursor.unwrap().selection().unwrap();
        assert_eq!(sel.0 .0, 0);
        assert_eq!(sel.1 .0, 2);

        // 正向从块 0 拖过代码块（y 落在代码块区域内）再到块 3
        render_frame(&mut app, &ctx, vec![]);
        let start0 = pos_at_char(&app, 0, 1);
        let over_code_y = {
            let r0 = app.reading_block_geoms.iter().find(|g| g.0 == 0).unwrap().1;
            let r2 = app.reading_block_geoms.iter().find(|g| g.0 == 2).unwrap().1;
            egui::pos2(r0.left() + 30.0, (r0.bottom() + r2.top()) * 0.5)
        };
        render_frame(&mut app, &ctx, vec![move_ev(start0), btn_ev(start0, true)]);
        render_frame(&mut app, &ctx, vec![move_ev(over_code_y)]);
        let mid = app.reading_cursor.unwrap();
        assert_ne!(mid.block, 1, "代码块不进入阅读光标块下标");
        let target3 = pos_at_char(&app, 3, 4);
        render_frame(&mut app, &ctx, vec![move_ev(target3)]);
        render_frame(&mut app, &ctx, vec![btn_ev(target3, false)]);
        let cur = app.reading_cursor.unwrap();
        assert_eq!(cur.block, 3);
        assert_eq!(cur.anchor, mid.anchor);
        assert_eq!(cur.selection().unwrap().1 .0, 3);
    }

    #[test]
    fn single_click_collapses_without_entering_block_edit() {
        let mut app = app_with_blocks("第一段 abcdef\n\n第二段 ghijkl\n");
        let ctx = egui::Context::default();
        render_frame(&mut app, &ctx, vec![]);

        let p = pos_at_char(&app, 0, 3);
        render_frame(&mut app, &ctx, vec![move_ev(p), btn_ev(p, true)]);
        render_frame(&mut app, &ctx, vec![btn_ev(p, false)]);
        assert!(!app.reading_drag_active);
        assert!(app.editing_block.is_none(), "单击阅读块不进块编辑");
        let cur = app.reading_cursor.unwrap();
        assert_eq!(cur.selection(), None);
        assert_eq!(cur.anchor, Some((0, cur.offset)));
    }

    #[test]
    fn double_click_still_enters_block_edit_and_clears_reading_state() {
        let mut app = app_with_blocks("第一段 abcdef\n\n第二段 ghijkl\n");
        let ctx = egui::Context::default();
        render_frame(&mut app, &ctx, vec![]);

        let p2 = pos_at_char(&app, 1, 2);
        render_frame(&mut app, &ctx, vec![move_ev(p2), btn_ev(p2, true)]);
        render_frame(&mut app, &ctx, vec![btn_ev(p2, false)]);
        render_frame(&mut app, &ctx, vec![btn_ev(p2, true)]);
        render_frame(&mut app, &ctx, vec![btn_ev(p2, false)]);
        assert_eq!(app.editing_block, Some(1), "双击仍应进入该块编辑");
        assert!(app.reading_cursor.is_none());
        assert!(!app.reading_drag_active);
    }
}

#[cfg(test)]
mod table_drag_tests {
    use super::*;

    fn raw_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        }
    }

    fn move_ev(p: egui::Pos2) -> egui::Event {
        egui::Event::PointerMoved(p)
    }

    fn btn_ev(p: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos: p,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn app_with_table(src: &str) -> App {
        let mut app = App::new(Vec::new(), None);
        app.auto_save = false;
        app.mode = Mode::Wysiwyg;
        app.tabs = vec![Tab::new(None, src.to_string())];
        app.active = 0;
        app
    }

    fn run_table_frame(
        app: &mut App,
        ctx: &egui::Context,
        view_w: f32,
        events: Vec<egui::Event>,
    ) -> (egui::Rect, Vec<f32>) {
        let mut input = raw_input();
        input.events = events;
        let mut out = None;
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.vertical(|ui| {
                    ui.set_width(view_w);
                    let block = app.tabs[0].doc.blocks[0].clone();
                    if let Block::Table { head, aligns, rows } = &block {
                        let pal = app.pal();
                        let fs = app.font_size;
                        let base = InlineStyle {
                            size: fs,
                            line_height: app.line_height,
                            bold: false,
                            italic: false,
                            color: pal.text,
                            mono: false,
                            strike: false,
                            underline: false,
                            spell_bad: false,
                        };
                        let tid = app.table_view_id(head, rows, Some(0));
                        let info = app.render_table(ui, tid, head, aligns, rows, &base, pal, fs);
                        out = Some((info.rect, info.widths));
                    }
                });
            });
        });
        out.expect("block 0 must be a table")
    }

    #[test]
    fn narrow_table_fills_view_and_wide_table_never_squeezes() {
        let mut app = app_with_table("| A | B | C |\n| --- | --- | --- |\n| 1 | 2 | 3 |\n");
        let ctx = egui::Context::default();
        let (_, w) = run_table_frame(&mut app, &ctx, 760.0, vec![]);
        let sum: f32 = w.iter().sum();
        assert!((sum - 758.0).abs() < 2.0, "窄表应铺满横向空间: {sum}");

        // 4 列长文本在 760 宽视图里应全部可见（每列 >= 舒适宽），无需横滚
        let long = "这是一段相当长的中文说明文字用来撑开自然列宽避免被压缩";
        let wide_src = format!(
            "| {long} | {long} | {long} | {long} |\n| --- | --- | --- | --- |\n| {long} | {long} | {long} | {long} |\n"
        );
        let mut app2 = app_with_table(&wide_src);
        let ctx2 = egui::Context::default();
        let (_, w2) = run_table_frame(&mut app2, &ctx2, 760.0, vec![]);
        let sum2: f32 = w2.iter().sum();
        let comfort = table_view::comfort_col_width(app2.font_size);
        assert!((sum2 - 758.0).abs() < 3.0, "4 列长文本应收进视图: {sum2}");
        assert!(w2.iter().all(|&x| x >= comfort - 0.5), "每列不小于舒适宽: {w2:?}");

        // 12 列超宽表保不住舒适宽时才横向滚动，且不低于最小列宽
        let cols = std::iter::repeat(long).take(12).collect::<Vec<_>>().join(" | ");
        let seps = std::iter::repeat("---").take(12).collect::<Vec<_>>().join(" | ");
        let ultra_src = format!("| {cols} |\n| {seps} |\n");
        let mut app3 = app_with_table(&ultra_src);
        let ctx3 = egui::Context::default();
        let (_, w3) = run_table_frame(&mut app3, &ctx3, 760.0, vec![]);
        let min_w = table_view::min_col_width(app3.font_size);
        assert!(w3.iter().sum::<f32>() > 760.0, "12 列超宽表应横向滚动: {}", w3.iter().sum::<f32>());
        assert!(w3.iter().all(|&x| x >= min_w));
    }

    #[test]
    fn col_separator_drag_changes_only_col_and_never_touches_source() {
        let src = "| 名称 | 说明 | 数值 |\n| --- | --- | --- |\n| alpha | beta | 1 |\n| gamma | delta | 2 |\n";
        let mut app = app_with_table(src);
        let ctx = egui::Context::default();
        let (rect, w0) = run_table_frame(&mut app, &ctx, 760.0, vec![]);
        assert!(app.table_widths.is_empty(), "未手动调整前不写手动宽度表");

        let p = egui::pos2(rect.left() + w0[0], rect.top() + 12.0);
        let p2 = egui::pos2(p.x + 60.0, p.y);
        run_table_frame(&mut app, &ctx, 760.0, vec![move_ev(p)]);
        run_table_frame(&mut app, &ctx, 760.0, vec![btn_ev(p, true)]);
        run_table_frame(&mut app, &ctx, 760.0, vec![move_ev(p2)]);
        run_table_frame(&mut app, &ctx, 760.0, vec![btn_ev(p2, false)]);
        let (_, w1) = run_table_frame(&mut app, &ctx, 760.0, vec![]);

        assert!(
            (w1[0] - w0[0] - 60.0).abs() < 2.0,
            "第 0 列应增加约 60px: {w0:?} -> {w1:?}"
        );
        assert!(
            (w1[1] - w0[1]).abs() < 0.5,
            "拖列线不影响相邻列: {w0:?} -> {w1:?}"
        );
        assert!(!app.table_widths.is_empty(), "手动调整后记录视图列宽");
        assert_eq!(app.tabs[0].source, src, "拖列宽绝不能改源文件内容");
        assert!(!app.tabs[0].dirty, "拖列宽绝不能标 dirty");
        assert_eq!(app.tabs[0].rev, 0, "拖列宽绝不能递增 rev");
        assert!(app.editing_block.is_none());
        assert!(!app.reading_drag_active);
    }

    #[test]
    fn min_col_width_floor_and_total_width_grip_work() {
        let src = "| 第一列标题 | 第二列标题 | 第三列标题 |\n| --- | --- | --- |\n| 内容甲 | 内容乙 | 内容丙 |\n";
        let mut app = app_with_table(src);
        let ctx = egui::Context::default();
        let (rect, w0) = run_table_frame(&mut app, &ctx, 760.0, vec![]);
        let min_w = table_view::min_col_width(app.font_size);

        // 大幅向左拖第 0 列分隔线：不低于最小列宽
        let p = egui::pos2(rect.left() + w0[0], rect.top() + 10.0);
        let far = egui::pos2(p.x - 3000.0, p.y);
        run_table_frame(&mut app, &ctx, 760.0, vec![move_ev(p)]);
        run_table_frame(&mut app, &ctx, 760.0, vec![btn_ev(p, true)]);
        run_table_frame(&mut app, &ctx, 760.0, vec![move_ev(far)]);
        run_table_frame(&mut app, &ctx, 760.0, vec![btn_ev(far, false)]);
        let (rect_after, w1) = run_table_frame(&mut app, &ctx, 760.0, vec![]);
        assert!(w1[0] >= min_w - 0.01, "列宽不能小于最小列宽: {w1:?}");

        // 拖表格右边缘把手：整表总宽按比例增加约 200px
        let sum_before: f32 = w1.iter().sum();
        let rp = egui::pos2(rect_after.right(), rect_after.top() + 20.0);
        let rp2 = egui::pos2(rp.x + 200.0, rp.y);
        run_table_frame(&mut app, &ctx, 760.0, vec![move_ev(rp)]);
        run_table_frame(&mut app, &ctx, 760.0, vec![btn_ev(rp, true)]);
        run_table_frame(&mut app, &ctx, 760.0, vec![move_ev(rp2)]);
        run_table_frame(&mut app, &ctx, 760.0, vec![btn_ev(rp2, false)]);
        let (_, w2) = run_table_frame(&mut app, &ctx, 760.0, vec![]);
        let sum_after: f32 = w2.iter().sum();
        assert!(
            (sum_after - sum_before - 200.0).abs() < 3.0,
            "拖右边缘应调整整表总宽: {sum_before} -> {sum_after}"
        );
        assert_eq!(app.tabs[0].source, src);
        assert!(!app.tabs[0].dirty);
    }
}
